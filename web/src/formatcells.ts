// The Format cells dialog (Ctrl+1): number, alignment, font, border and fill of the selected
// cells, applied together as one undo step. Only what is changed in it is sent, so cells that
// differ keep their differences.

import "./cellstyles.css";
import { drawLine, LINE_STYLES } from "./cellborders";
import { cellInk, drawShaped, FONTS, fontStack, STACKED } from "./celltext";
import { isLight, readable } from "./contrast";
import { icon, type IconName } from "./icons";
import { colorName, selectBox, SWATCHES, swatchPopup } from "./shell/dropdown";
import { THEME_EVENT } from "./theme";
import { busy, dialogParts, el, formErrors, isBusy, openModal } from "./ui";
import type { Rpc } from "./api";
import type { CellFormat, CellLine, CellStyle, LinePatch, LinesPatch, MergeMode, StylePatch } from "./protocol";

export type FormatTab = "Number" | "Alignment" | "Font" | "Border" | "Fill";
const TABS: FormatTab[] = ["Number", "Alignment", "Font", "Border", "Fill"];

export interface FormatCellsHost {
  rpc: Rpc;
  sheet: number;
  /** What the dialog formats, in words: `B2:D5`, or the columns of a Table. */
  name: string;
  /** The active cell: its place, its text and which side its kind of value stands on. */
  row: number;
  column: number;
  text: string;
  align: "left" | "center" | "right";
  style: CellStyle | undefined;
  /** The styles of the first and the last cell of the selection, for its outline. */
  corners: [CellStyle | undefined, CellStyle | undefined];
  rows: number;
  columns: number;
  merged: boolean;
  /** Columns of a Table: they take fewer formats, each for every row. */
  table: boolean;
  /** Apply; the answer is why it could not be, or null. */
  apply(format: CellFormat): Promise<string | null>;
  closed(): void;
}

// ------------------------------------------------------------------ number format codes

type Category = "general" | "number" | "currency" | "date" | "time" | "percent" | "scientific" | "text" | "custom";
const CATEGORIES: [Category, string][] = [
  ["general", "General"], ["number", "Number"], ["currency", "Currency"], ["date", "Date"], ["time", "Time"],
  ["percent", "Percent"], ["scientific", "Scientific"], ["text", "Text"], ["custom", "Custom"],
];
const NEGATIVES: [string, string][] = [["minus", "-1,234.10"], ["brackets", "(1,234.10)"], ["red", "-1,234.10 in red"], ["redbrackets", "(1,234.10) in red"]];
const SYMBOLS = ["$", "€", "£", "¥", "₹", "CHF", "AUD", "CAD", "SEK"];
const DATES: [string, string][] = [
  ["yyyy-mm-dd", "2026-11-01"], ["dd/mm/yyyy", "01/11/2026"], ["mm/dd/yyyy", "11/01/2026"], ["d mmm yyyy", "1 Nov 2026"], ["mmm d, yyyy", "Nov 1, 2026"],
  ["d mmmm yyyy", "1 November 2026"], ["dddd, d mmmm yyyy", "Sunday, 1 November 2026"], ["mmm yyyy", "Nov 2026"], ["d mmm", "1 Nov"], ["yyyy-mm-dd hh:mm", "2026-11-01 13:45"],
];
const TIMES: [string, string][] = [["hh:mm", "13:45"], ["hh:mm:ss", "13:45:30"], ["h:mm AM/PM", "1:45 PM"], ["h:mm:ss AM/PM", "1:45:30 PM"], ["[h]:mm", "37:45, hours in all"], ["[h]:mm:ss", "37:45:30, hours in all"]];

export interface NumberParts { category: Category; decimals: number; thousands: boolean; symbol: string; negative: string; code: string }

/** The code of the parts. A Table's column writes a currency's letters its own way. */
export function codeOf(p: NumberParts, table = false): string {
  const decimals = p.decimals ? `.${"0".repeat(p.decimals)}` : "";
  const signed = (body: string) => p.negative === "brackets" ? `${body};(${body})` : p.negative === "red" ? `${body};[Red]-${body}` : p.negative === "redbrackets" ? `${body};[Red](${body})` : body;
  switch (p.category) {
    case "general": return "";
    case "number": return signed(`${p.thousands ? "#,##" : ""}0${decimals}`);
    case "currency": return signed(`${p.symbol.length === 1 ? p.symbol : table ? `[$${p.symbol}]` : `"${p.symbol} "`}#,##0${decimals}`);
    case "percent": return `0${decimals}%`;
    case "scientific": return `0${decimals}E+00`;
    case "text": return "@";
    default: return p.code;
  }
}

/** The parts of a code; one that they cannot say is a custom one. */
export function partsOf(code: string): NumberParts {
  const p: NumberParts = { category: "custom", decimals: 2, thousands: true, symbol: "$", negative: "minus", code };
  if (!code || code.toLowerCase() === "general") return { ...p, category: "general" };
  if (code === "@") return { ...p, category: "text" };
  if (DATES.some(([c]) => c === code)) return { ...p, category: "date" };
  if (TIMES.some(([c]) => c === code)) return { ...p, category: "time" };
  const [body, second] = code.split(";");
  p.decimals = /0\.(0+)/.exec(body)?.[1].length ?? 0;
  p.thousands = body.includes("#,##0");
  p.negative = second === undefined ? "minus" : second.startsWith("[Red]") ? (second.includes("(") ? "redbrackets" : "red") : "brackets";
  const symbol = /^(?:([$€£¥₹])|\[\$([^\]\-]{1,5})[^\]]*\]|"([^" ]{1,5}) ")/.exec(body);
  p.symbol = symbol?.[1] ?? symbol?.[2] ?? symbol?.[3] ?? "$";
  const same = (category: Category) => [false, true].some((table) => codeOf({ ...p, category }, table) === code);
  p.category = (["percent", "scientific", "number", "currency"] as const).find(same) ?? "custom";
  return p;
}

const RECENT = "alephgrid.numberCodes";
function recentCodes(): string[] {
  try { const v = JSON.parse(localStorage.getItem(RECENT) ?? "[]"); return Array.isArray(v) ? v.filter((x) => typeof x === "string").slice(0, 8) : []; } catch { return []; }
}
function keepCode(code: string): void {
  try { localStorage.setItem(RECENT, JSON.stringify([code, ...recentCodes().filter((c) => c !== code)].slice(0, 8))); } catch { /* not kept */ }
}

// ------------------------------------------------------------------ the preview

/** What the cell looks like with the patch on it. */
export function patched(style: CellStyle | undefined, patch: StylePatch): CellStyle {
  const { underline, u, script, font, rotation, indent, num_fmt, ...rest } = patch, st = { ...style, ...rest } as CellStyle;
  if (u !== undefined) { st.u = u; st.uu = false; }
  if (underline !== undefined) { st.u = underline !== "none"; st.uu = underline === "double"; }
  if (script !== undefined) st.script = script || undefined;
  if (font !== undefined) st.font = font || undefined;
  if (rotation !== undefined) st.rotation = rotation || undefined;
  if (indent !== undefined) st.indent = indent || undefined;
  if (num_fmt !== undefined) st.num_fmt = num_fmt || undefined;
  for (const key of ["color", "fill", "h", "v"] as const) if (!st[key]) delete st[key];
  return st;
}

const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();

/** A canvas that is sharp on this screen, and its context in CSS pixels. */
function sized(canvas: HTMLCanvasElement, w: number, h: number): CanvasRenderingContext2D {
  const ratio = devicePixelRatio || 1;
  canvas.width = w * ratio; canvas.height = h * ratio;
  canvas.style.width = `${w}px`; canvas.style.height = `${h}px`;
  const ctx = canvas.getContext("2d")!;
  ctx.scale(ratio, ratio);
  return ctx;
}

const PREVIEW_W = 522;
type Sides = Partial<Record<"top" | "right" | "bottom" | "left", CellLine | null>>;
/** The cell as it will look, with a little of the sheet around it. */
function drawPreview(canvas: HTMLCanvasElement, H: number, st: CellStyle, text: string, align: "left" | "center" | "right", lines: Sides): void {
  const ctx = sized(canvas, PREVIEW_W, H), bg = css("--grid-bg"), x = 48, y = 9, w = PREVIEW_W - 2 * x, h = H - 2 * y;
  ctx.fillStyle = bg; ctx.fillRect(0, 0, PREVIEW_W, H);
  if (st.fill) { ctx.fillStyle = st.fill; ctx.fillRect(x, y, w, h); }
  ctx.fillStyle = css("--grid-line") || css("--line");
  for (const at of [x, x + w]) ctx.fillRect(at, 0, 1, H);
  for (const at of [y, y + h]) ctx.fillRect(0, at, PREVIEW_W, 1);
  const side = (l: CellLine | null | undefined, across: boolean, at: number, from: number, to: number) => { if (l) drawLine(ctx, l, across, at, from, to, lineInk(l, bg), bg); };
  side(lines.top, true, y, x, x + w + 1); side(lines.bottom, true, y + h, x, x + w + 1); side(lines.left, false, x, y, y + h + 1); side(lines.right, false, x + w, y, y + h + 1);
  const size = Math.min(st.size ?? 13, 48);
  ctx.fillStyle = readable(cellInk(st, text, css("--danger")) ?? css("--text"), st.fill, bg);
  ctx.font = `${st.i ? "italic " : ""}${st.b ? "600 " : ""}${st.script ? Math.round(size * 0.7) : size}px ${fontStack(st.font, css("--font-grid"))}`;
  drawShaped(ctx, text, { ...st, h: st.h === "centercontinuous" ? "center" : st.h }, { x: x + 1, y: y + 1, w: w - 1, h: h - 1, align, size });
}

/** A line's colour as the sheet draws it. */
const lineInk = (l: CellLine, bg: string): string => (l.color ? (isLight(bg) ? l.color : readable(l.color, undefined, bg)) : css("--text"));

// ------------------------------------------------------------------ the dialog

const field = (label: string, control: HTMLElement, wide = false) => el("label", { class: `side-field${wide ? " fc-wide" : ""}` }, el("span", {}, label), control);
const options = (list: [string, string][]) => list.map(([value, label]) => el("option", { value }, label));

/** A colour that may be left to the sheet: `none` names that choice. */
function colorField(label: string, none: string, now: string, pick: (color: string) => void): HTMLButtonElement & { set(color: string): void } {
  let value = now;
  const chip = el("span", { class: "swatch-chip", "aria-hidden": "true" }), text = el("span", { class: "swatch-code" });
  const show = () => {
    chip.style.background = value; chip.classList.toggle("fc-chip-none", !value);
    const said = value ? colorName(value) : none;
    text.textContent = said; button.title = value; button.setAttribute("aria-label", `${label}: ${said}`);
  };
  const button = el("button", { class: "swatch-field", type: "button", "aria-haspopup": "dialog", "aria-expanded": "false",
    onclick: () => swatchPopup(button, { label, none, current: () => value || undefined, pick: (c) => { value = c; show(); pick(c); } }) }, chip, text, icon("chevron", 12));
  show();
  return Object.assign(button, { set: (c: string) => { value = c; show(); } });
}

const FILLS = "alephgrid.fillColors";
function recentFills(): string[] {
  try { const v = JSON.parse(localStorage.getItem(FILLS) ?? "[]"); return Array.isArray(v) ? v.filter((x) => typeof x === "string" && /^#[0-9A-F]{6}$/.test(x)).slice(0, 6) : []; } catch { return []; }
}
function keepFill(color: string): void {
  if (SWATCHES.some(([, c]) => c === color)) return;
  try { localStorage.setItem(FILLS, JSON.stringify([color, ...recentFills().filter((c) => c !== color)].slice(0, 6))); } catch { /* not kept */ }
}

/** The colours of a fill, open to choose from: one Tab stop, and the arrow keys move in it. */
function fillPicker(now: string, pick: (color: string) => void): HTMLElement {
  let value = now.toUpperCase();
  const recent = recentFills(), buttons: HTMLButtonElement[] = [];
  const choose = (color: string) => { value = color; show(); pick(color); };
  const swatch = (color: string, name: string) => {
    const b = el("button", { class: color ? "swatch" : "btn fc-no-fill", type: "button", title: color ? name : "", "aria-label": name, "data-color": color, ...(color ? { style: `--swatch:${color}` } : {}), onclick: () => choose(color) },
      ...(color ? [] : [el("span", { class: "swatch-chip fc-chip-none", "aria-hidden": "true" }), name]));
    buttons.push(b);
    return b;
  };
  const said = el("p", { class: "side-note", role: "status" });
  const custom = el("input", { type: "color", class: "swatch-input", tabindex: "-1", "aria-hidden": "true", value: /^#[0-9A-F]{6}$/.test(value) ? value.toLowerCase() : "#047857" });
  custom.addEventListener("change", () => choose(custom.value.toUpperCase()));
  const show = () => {
    said.textContent = value ? colorName(value) : "No fill";
    said.title = value;
    const at = buttons.findIndex((b) => b.dataset.color === value);
    buttons.forEach((b, i) => { b.setAttribute("aria-pressed", String(i === at)); b.tabIndex = i === Math.max(at, 0) ? 0 : -1; });
  };
  const none = swatch("", "No fill");
  const grid = el("div", { class: "fc-swatches" }, ...SWATCHES.map(([name, color]) => swatch(color, name)));
  const own = recent.length ? el("div", { class: "side-field" }, el("span", {}, "Recent colors"), el("div", { class: "fc-swatches" }, ...recent.map((c) => swatch(c, `${colorName(c)}, ${c}`)))) : null;
  const box = el("div", { class: "fc-fill" },
    el("div", { class: "side-field", role: "group", "aria-label": "Fill color" }, el("span", {}, "Fill color"), none, grid),
    el("div", { class: "fc-fields" }, el("div", { class: "side-field" }, el("span", {}, "Chosen"), said), el("div", { class: "swatch-more" }, el("button", { class: "btn fc-more", type: "button", onclick: () => custom.click() }, "More colors…"), custom), own));
  box.addEventListener("keydown", (e) => {
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const step = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: at === 0 ? 1 : 6, ArrowUp: -6 }[e.key];
    if (at < 0 || !step) return;
    e.preventDefault();
    const to = Math.max(0, Math.min(buttons.length - 1, at + step));
    buttons[at].tabIndex = -1; buttons[to].tabIndex = 0;
    buttons[to].focus();
  });
  show();
  return box;
}

export function openFormatCells(host: FormatCellsHost, first: FormatTab = "Number"): void {
  const start = host.style ?? {}, patch: StylePatch = {}, lines: LinesPatch = {};
  let merge: MergeMode | undefined, sample = host.text, seq = 0, wait = 0, ready = true;
  const now = () => patched(start, patch);
  const change = (p: StylePatch) => { Object.assign(patch, p); show(); };
  const error = el("div", { class: "dialog-error", role: "alert" });
  type Side = keyof LinesPatch;
  const lineOf = (st: CellStyle | undefined, side: "t" | "r" | "b" | "l"): CellLine | null => (st?.borders?.includes(side) ? st.lines?.[side] ?? { style: "thin" } : null);
  const [a, b] = host.corners, manyRows = host.rows > 1, manyColumns = host.columns > 1;
  const drawn: Record<Side, CellLine | null> = { top: lineOf(a, "t"), left: lineOf(a, "l"), bottom: lineOf(b, "b"), right: lineOf(b, "r"), between_rows: manyRows ? lineOf(a, "b") : null, between_columns: manyColumns ? lineOf(a, "r") : null };
  const canvas = el("canvas", { class: "fc-canvas", role: "img" });
  let tab: FormatTab = first;
  const show = () => {
    // In the middle, where it reads best, except where up and down is what is being chosen.
    const up = tab === "Alignment", st = now();
    drawPreview(canvas, up ? 88 : 56, up || st.v === "justify" || st.v === "distributed" ? st : { ...st, v: "center" }, sample || "Text", host.align, drawn);
    canvas.setAttribute("aria-label", `Preview: ${sample || "Text"}`);
  };
  const check = (label: string, on: boolean, set: (on: boolean) => void) => {
    const box = el("input", { type: "checkbox", checked: on });
    box.addEventListener("change", () => set(box.checked));
    return { row: el("label", { class: "side-check" }, box, label), box };
  };
  const number = (label: string, value: number, min: number, max: number, set: (n: number) => void) => {
    const input = el("input", { type: "number", class: "side-input", min, max, step: 1, value: String(value), "aria-label": label });
    input.addEventListener("input", () => { const n = Math.round(Number(input.value)); if (input.value !== "" && n >= min && n <= max) set(n); });
    return input;
  };
  const choice = (label: string, list: [string, string][], value: string, set: (v: string) => void) => {
    const box = selectBox({ "aria-label": label }, ...options(list.some(([v]) => v === value) ? list : [...list, [value, value]]));
    box.value = value;
    box.addEventListener("change", () => set(box.value));
    return box;
  };

  // Number
  const parts = partsOf(start.num_fmt ?? "");
  const said = el("p", { class: "side-note fc-said", role: "status", id: "fc-said" });
  const code = el("input", { class: "side-input mono", type: "text", spellcheck: "false", autocomplete: "off", maxlength: 255, value: start.num_fmt ?? "", "aria-label": "Format code", "aria-describedby": "fc-said" });
  const look = () => {
    clearTimeout(wait);
    const mine = ++seq;
    wait = window.setTimeout(async () => {
      const wanted = patch.num_fmt ?? start.num_fmt ?? "";
      try {
        const p = await host.rpc.call("sheet_format_preview", { sheet: host.sheet, row: host.row, column: host.column, code: wanted });
        if (mine !== seq) return;
        ready = p.valid;
        code.setAttribute("aria-invalid", String(!p.valid));
        said.textContent = !p.valid ? "This format code is not complete. Check its quotes and brackets." : p.sample && (!host.table || patch.num_fmt !== undefined) ? `Example: 1234.567 shows as ${p.text}` : "";
        // Words stay as they are under a number format.
        sample = !p.valid ? host.text : p.sample ? host.text || p.text : p.text;
        show();
      } catch { if (mine === seq) said.textContent = ""; }
    }, 120);
  };
  const setCode = () => { change({ num_fmt: codeOf(parts, host.table) }); if (parts.category !== "custom") code.value = patch.num_fmt ?? ""; look(); };
  const numberFields = el("div", { class: "fc-fields" });
  const category = el("div", { class: "fc-categories", role: "radiogroup", "aria-label": "Category" });
  const drawNumber = () => {
    for (const b of category.children) { const on = (b as HTMLElement).dataset.category === parts.category; b.setAttribute("aria-checked", String(on)); (b as HTMLElement).tabIndex = on ? 0 : -1; }
    const c = parts.category, rows: (HTMLElement | null)[] = [];
    if (["number", "currency", "percent", "scientific"].includes(c)) rows.push(field("Decimal places", number("Decimal places", parts.decimals, 0, 10, (n) => { parts.decimals = n; setCode(); })));
    if (c === "number") rows.push(check("Thousands separator", parts.thousands, (on) => { parts.thousands = on; setCode(); }).row);
    if (c === "currency") rows.push(field("Symbol", choice("Symbol", SYMBOLS.map((s) => [s, s]), parts.symbol, (s) => { parts.symbol = s; setCode(); })));
    if ((c === "number" || c === "currency") && !host.table) rows.push(field("Negative numbers", choice("Negative numbers", NEGATIVES, parts.negative, (v) => { parts.negative = v; setCode(); })));
    if (c === "date" || c === "time") {
      const list = host.table ? DATES.filter(([d]) => /^yyyy-mm-dd/.test(d)) : c === "date" ? DATES : TIMES;
      rows.push(field("Format", choice("Format", list, parts.code, (v) => { parts.code = v; setCode(); })));
    }
    if (c === "general") rows.push(el("p", { class: "side-note" }, "Numbers as they are, with no format of their own."));
    if (c === "text") rows.push(el("p", { class: "side-note" }, "What is typed next stays text, numbers too."));
    if (c === "custom") {
      const recent = recentCodes();
      rows.push(field("Format code", code), el("p", { class: "side-note" }, "Up to four parts, split by semicolons: positive; negative; zero; text."),
        recent.length ? el("div", { class: "side-field" }, el("span", {}, "Recent codes"), el("div", { class: "fc-recent" }, ...recent.map((r) =>
          el("button", { class: "btn btn-small mono", type: "button", onclick: () => { code.value = r; parts.code = r; setCode(); } }, r)))) : null);
    }
    numberFields.replaceChildren(...rows.filter((x): x is HTMLElement => !!x), said);
  };
  const categories = host.table ? CATEGORIES.filter(([c]) => !["time", "scientific", "text"].includes(c)) : CATEGORIES;
  const chooseCategory = (c: Category) => {
    // The code so far is where a custom one starts.
    if (c === "custom") parts.code = code.value || "#,##0.00";
    if (c === "date" || c === "time") { const list = c === "date" ? DATES : TIMES; if (!list.some(([v]) => v === parts.code)) parts.code = list[0][0]; }
    parts.category = c;
    if (c === "custom") code.value = parts.code;
    drawNumber(); setCode();
  };
  category.append(...categories.map(([c, label]) => el("button", { type: "button", role: "radio", "data-category": c, onclick: () => chooseCategory(c) }, label)));
  category.addEventListener("keydown", (e) => {
    const step = e.key === "ArrowDown" || e.key === "ArrowRight" ? 1 : e.key === "ArrowUp" || e.key === "ArrowLeft" ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const at = categories.findIndex(([c]) => c === parts.category), next = (at + step + categories.length) % categories.length;
    chooseCategory(categories[next][0]);
    (category.children[next] as HTMLElement).focus();
  });
  code.addEventListener("input", () => { parts.code = code.value; setCode(); });

  // Alignment
  const horizontal: [string, string][] = [["general", "General"], ["left", "Left"], ["center", "Center"], ["right", "Right"],
    ...(host.table ? [] : [["fill", "Fill, repeated"], ["justify", "Justify"], ["centercontinuous", "Center across selection"], ["distributed", "Distributed"]] as [string, string][])];
  const rotation = start.rotation ?? 0;
  const angle = number("Angle", rotation === STACKED ? 0 : rotation, -90, 90, (n) => { stacked.box.checked = false; change({ rotation: n }); });
  const stacked = check("Stacked text", rotation === STACKED, (on) => { angle.disabled = on; change({ rotation: on ? STACKED : Number(angle.value) || 0 }); });
  angle.disabled = rotation === STACKED;
  const wrap = check("Wrap text", !!start.wrap, (on) => { if (on && shrink.box.checked) { shrink.box.checked = false; Object.assign(patch, { shrink: false }); } change({ wrap: on }); });
  const shrink = check("Shrink to fit", !!start.shrink, (on) => { if (on && wrap.box.checked) { wrap.box.checked = false; Object.assign(patch, { wrap: false }); } change({ shrink: on }); });
  const joined = check("Merge cells", host.merged, (on) => { merge = on === host.merged ? undefined : on ? "merge" : "unmerge"; });
  joined.box.disabled = host.rows * host.columns < 2 && !host.merged;
  if (joined.box.disabled) { joined.row.classList.add("fc-off"); joined.row.append(el("span", { class: "fc-why" }, "Select two or more cells first")); }
  const alignment = el("div", { class: "fc-fields" },
    el("div", { class: "side-pair" },
      field("Horizontal", choice("Horizontal", horizontal, start.h ?? "general", (v) => change({ h: v === "general" ? "" : v }))),
      host.table ? null : field("Vertical", choice("Vertical", [["top", "Top"], ["center", "Middle"], ["bottom", "Bottom"], ["justify", "Justify"], ["distributed", "Distributed"]], start.v ?? "bottom", (v) => change({ v: v === "bottom" ? "" : v }))),
      host.table ? null : field("Indent (0 to 15)", number("Indent", start.indent ?? 0, 0, 15, (n) => change({ indent: n }))),
      host.table ? null : field("Angle (-90 to 90 degrees)", angle)),
    el("div", { class: "fc-checks" }, wrap.row, ...(host.table ? [] : [shrink.row, stacked.row, joined.row])));

  // Font
  const under = choice("Underline", [["none", "None"], ["single", "Single"], ...(host.table ? [] : [["double", "Double"]] as [string, string][])], start.uu ? "double" : start.u ? "single" : "none",
    (v) => change(host.table ? { u: v !== "none" } : { underline: v }));
  const scripts = (["super", "sub"] as const).map((kind, i) => check(i ? "Subscript" : "Superscript", start.script === kind, (on) => { if (on) scripts[1 - i].box.checked = false; change({ script: on ? kind : "" }); }));
  const font = el("div", { class: "fc-fields" },
    el("div", { class: "side-pair" },
      host.table ? null : field("Font", choice("Font", FONTS.map((f) => [f.name, f.label]), start.font ?? "", (v) => change({ font: v }))),
      host.table ? null : field("Size", number("Size", start.size ?? 13, 6, 96, (n) => change({ size: n }))),
      field("Underline", under),
      el("div", { class: "side-field" }, el("span", {}, "Color"), colorField("Color", "Automatic", start.color ?? "", (c) => change({ color: c })))),
    el("div", { class: "fc-checks fc-checks-3" }, check("Bold", !!start.b, (on) => change({ b: on })).row, check("Italic", !!start.i, (on) => change({ i: on })).row,
      check("Strikethrough", !!start.s, (on) => change({ s: on })).row, ...(host.table ? [] : scripts.map((s) => s.row))));

  // Border
  let line = "thin", lineColor = "";
  const BOX = { w: 240, h: 132, m: 14 };
  const box = el("canvas", { class: "fc-canvas fc-box", "aria-hidden": "true", title: "Click an edge to put the line there" });
  const sides: [Side, string, IconName, boolean][] = [["top", "Top border", "borderTop", true], ["between_rows", "Border between rows", "borderRows", manyRows], ["bottom", "Bottom border", "borderBottom", true],
    ["left", "Left border", "borderLeft", true], ["between_columns", "Border between columns", "borderColumns", manyColumns], ["right", "Right border", "borderRight", true]];
  const toggle = (side: Side) => put([side], !(drawn[side]?.style === line && (drawn[side]?.color ?? "") === lineColor));
  const sideButtons = sides.map(([side, label, face, can]) => el("button", { class: "icon-btn fc-side", type: "button", disabled: !can, title: can ? label : `${label}: select more cells first`, "aria-label": label, onclick: () => toggle(side) }, icon(face)));
  const put = (which: Side[], on: boolean) => {
    for (const side of which) {
      const next: LinePatch = on ? { style: line, color: lineColor } : { style: "none" };
      lines[side] = next;
      drawn[side] = on ? { style: line, ...(lineColor ? { color: lineColor } : {}) } : null;
    }
    drawBox();
    show();
  };
  const drawBox = () => {
    const { w: W, h: H, m } = BOX, ctx = sized(box, W, H), bg = css("--grid-bg");
    ctx.fillStyle = bg; ctx.fillRect(0, 0, W, H);
    ctx.fillStyle = css("--text-3"); ctx.font = `13px ${css("--font-grid")}`; ctx.textAlign = "center"; ctx.textBaseline = "middle";
    const mx = W / 2, my = H / 2;
    for (const x of manyColumns ? [(m + mx) / 2, (mx + W - m) / 2] : [mx]) for (const y of manyRows ? [(m + my) / 2, (my + H - m) / 2] : [my]) ctx.fillText("Text", x, y + 1);
    // Where a line can go: the corners of the cells.
    ctx.fillStyle = css("--line-strong");
    for (const x of manyColumns ? [m, mx, W - m] : [m, W - m]) for (const y of manyRows ? [m, my, H - m] : [m, H - m]) { ctx.fillRect(x - 3, y, 7, 1); ctx.fillRect(x, y - 3, 1, 7); }
    const one = (side: Side, across: boolean, at: number, from: number, to: number) => { const l = drawn[side]; if (l) drawLine(ctx, l, across, at, from, to, lineInk(l, bg), bg); };
    one("between_rows", true, my, m, W - m); one("between_columns", false, mx, m, H - m);
    one("top", true, m, m, W - m + 1); one("bottom", true, H - m, m, W - m + 1); one("left", false, m, m, H - m + 1); one("right", false, W - m, m, H - m + 1);
    sides.forEach(([side], i) => sideButtons[i].setAttribute("aria-pressed", String(!!drawn[side])));
  };
  // The edge nearest to a click.
  box.addEventListener("click", (e) => {
    const { w: W, h: H, m } = BOX, near: [Side, number][] = [["top", Math.abs(e.offsetY - m)], ["bottom", Math.abs(e.offsetY - (H - m))], ["left", Math.abs(e.offsetX - m)], ["right", Math.abs(e.offsetX - (W - m))],
      ...(manyRows ? [["between_rows", Math.abs(e.offsetY - H / 2)] as [Side, number]] : []), ...(manyColumns ? [["between_columns", Math.abs(e.offsetX - W / 2)] as [Side, number]] : [])];
    near.sort((x, y) => x[1] - y[1]);
    if (near[0][1] <= 16) toggle(near[0][0]);
  });
  const inside: Side[] = [...(manyRows ? ["between_rows" as const] : []), ...(manyColumns ? ["between_columns" as const] : [])];
  const outline: Side[] = ["top", "right", "bottom", "left"];
  const styles = el("div", { class: "fc-lines", role: "radiogroup", "aria-label": "Line" }, ...LINE_STYLES.map((l) => el("button", { type: "button", role: "radio", title: l.label, "aria-label": l.label, "data-line": l.value, onclick: () => { line = l.value; drawLines(); } }, el("canvas", { "aria-hidden": "true" }))));
  const drawLines = () => {
    const bg = css("--bg");
    for (const b of styles.children as unknown as Iterable<HTMLElement>) {
      const on = b.dataset.line === line, l: CellLine = { style: b.dataset.line!, ...(lineColor ? { color: lineColor } : {}) };
      b.setAttribute("aria-checked", String(on)); b.tabIndex = on ? 0 : -1;
      const ctx = sized(b.firstElementChild as HTMLCanvasElement, 56, 9);
      drawLine(ctx, l, true, 4, 0, 56, lineInk(l, bg), "transparent");
    }
  };
  styles.addEventListener("keydown", (e) => {
    const step = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: 2, ArrowUp: -2 }[e.key];
    if (!step) return;
    e.preventDefault();
    const at = LINE_STYLES.findIndex((l) => l.value === line), to = (at + step + LINE_STYLES.length) % LINE_STYLES.length;
    line = LINE_STYLES[to].value; drawLines(); (styles.children[to] as HTMLElement).focus();
  });
  const preset = (label: string, face: IconName, run: () => void, off?: string) => el("button", { class: "btn", type: "button", disabled: !!off, title: off ?? "", onclick: run }, icon(face), label);
  const border = el("div", { class: "fc-border" },
    el("div", { class: "fc-fields" },
      el("div", { class: "side-field" }, el("span", {}, "Line"), styles),
      el("div", { class: "side-field" }, el("span", {}, "Color"), colorField("Line color", "Automatic", "", (c) => { lineColor = c; drawLines(); }))),
    el("div", { class: "fc-fields" },
      el("div", { class: "fc-row", role: "group", "aria-label": "Presets" },
        preset("None", "borderNone", () => put([...outline, ...inside], false)),
        preset("Outline", "borderOuter", () => put(outline, true)),
        preset("Inside", "borderInner", () => put(inside, true), inside.length ? undefined : "One cell has no lines inside")),
      el("div", { class: "fc-sides", role: "group", "aria-label": "Sides" }, el("div", {}, ...sideButtons.slice(0, 3)), box, el("div", {}, ...sideButtons.slice(3))),
      el("p", { class: "side-note" }, "Choose a line, then click where it goes. Click again to take it off.")));

  // Fill
  const fill = fillPicker(start.fill ?? "", (c) => change({ fill: c }));

  // Together
  const tabs = host.table ? TABS.filter((t) => t !== "Border") : TABS;
  const bodies: Record<FormatTab, HTMLElement> = { Number: el("div", { class: "fc-number" }, category, numberFields), Alignment: alignment, Font: font, Border: border, Fill: fill };
  const buttons = tabs.map((t) => el("button", { type: "button", role: "tab", class: "fn-tab", id: `fc-tab-${t}`, "aria-controls": `fc-panel-${t}`, onclick: () => open(t) }, t));
  const panels = tabs.map((t) => el("div", { class: "fc-panel", role: "tabpanel", id: `fc-panel-${t}`, "aria-labelledby": `fc-tab-${t}` }, bodies[t]));
  const previewRow = el("div", { class: "fc-preview" }, canvas);
  const open = (t: FormatTab) => {
    tabs.forEach((x, i) => { buttons[i].setAttribute("aria-selected", String(x === t)); buttons[i].tabIndex = x === t ? 0 : -1; panels[i].hidden = x !== t; });
    tab = t;
    previewRow.hidden = t === "Border";
    if (t === "Border") { drawBox(); drawLines(); } else show();
  };
  const bar = el("div", { class: "fn-tabs fc-tabs", role: "tablist", "aria-label": "Kinds of format" }, ...buttons);
  bar.addEventListener("keydown", (e) => {
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement), step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    if (at < 0 || !step) return;
    e.preventDefault();
    const next = (at + step + tabs.length) % tabs.length;
    open(tabs[next]); buttons[next].focus();
  });

  const repaint = () => { show(); drawBox(); drawLines(); };
  window.addEventListener(THEME_EVENT, repaint);
  const finish = () => { clearTimeout(wait); seq++; window.removeEventListener(THEME_EVENT, repaint); modal.close(); host.closed(); };
  const submit = async (e: Event) => {
    e.preventDefault();
    if (isBusy(apply)) return;
    errors.clear();
    const bad = form.querySelector<HTMLInputElement>("input:invalid");
    if (bad) {
      open(tabs[panels.findIndex((p) => p.contains(bad))]);
      errors.show(`${bad.getAttribute("aria-label") ?? "A number"} goes from ${bad.min} to ${bad.max}.`, bad);
      return;
    }
    if (patch.num_fmt && !ready) { open("Number"); said.textContent = ""; errors.show("This format code is not complete. Check its quotes and brackets.", code); return; }
    const style = Object.keys(patch).length ? patch : undefined, drawnLines = Object.keys(lines).length ? lines : undefined;
    if (!style && !drawnLines && !merge) { finish(); return; }
    const free = busy(apply);
    const why = await host.apply({ ...(style ? { style } : {}), ...(drawnLines ? { lines: drawnLines } : {}), ...(merge ? { merge } : {}) });
    free();
    if (why) { errors.show(why); return; }
    if (parts.category === "custom" && patch.num_fmt) keepCode(patch.num_fmt);
    if (patch.fill) keepFill(patch.fill);
    finish();
  };
  const apply = el("button", { class: "btn btn-primary", type: "submit" }, "Apply");
  const form = el("form", { class: "dialog sheet-dialog fc-dialog", novalidate: true, onsubmit: submit },
    ...dialogParts(host.table ? `Format ${host.name}` : `Format cells ${host.name}`, [bar, previewRow, ...panels, error],
      [el("button", { class: "btn", type: "button", onclick: () => finish() }, "Cancel"), apply], () => finish()));
  const errors = formErrors(form, error);
  const modal = openModal(form, finish);
  drawNumber(); open(tabs.includes(first) ? first : tabs[0]); show(); look();
  buttons[Math.max(0, tabs.indexOf(first))].focus();
}
