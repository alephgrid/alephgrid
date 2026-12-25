// Which cells go on which page: paper, margins, scale, manual breaks and repeated lines in,
// pages out. Nothing here reads cells or draws, so the print view, the printed pages and the
// page-break preview cannot disagree.

import type { PageMargins, PageSetup, Paper } from "../protocol";

/** CSS pixels in a millimetre: one grid pixel is one CSS pixel at 100%. */
export const MM = 96 / 25.4;
/** Paper upright, in millimetres. */
const SIZES: Record<Paper, [number, number]> = { a4: [210, 297], a3: [297, 420], letter: [215.9, 279.4], legal: [215.9, 355.6] };
export const PAPERS: { value: Paper; label: string }[] = [
  { value: "a4", label: "A4 (210 × 297 mm)" }, { value: "a3", label: "A3 (297 × 420 mm)" },
  { value: "letter", label: "Letter (8.5 × 11 in)" }, { value: "legal", label: "Legal (8.5 × 14 in)" },
];

/** The sets of margins that have a name, in millimetres. */
export const MARGINS: { id: "normal" | "narrow" | "wide"; label: string; margins: PageMargins }[] = [
  { id: "normal", label: "Normal", margins: { top: 19.1, right: 17.8, bottom: 19.1, left: 17.8, header: 7.6, footer: 7.6 } },
  { id: "narrow", label: "Narrow", margins: { top: 19.1, right: 6.4, bottom: 19.1, left: 6.4, header: 7.6, footer: 7.6 } },
  { id: "wide", label: "Wide", margins: { top: 25.4, right: 25.4, bottom: 25.4, left: 25.4, header: 12.7, footer: 12.7 } },
];
export const marginsName = (m: PageMargins): "normal" | "narrow" | "wide" | "custom" =>
  MARGINS.find((x) => (Object.keys(x.margins) as (keyof PageMargins)[]).every((k) => Math.abs(x.margins[k] - m[k]) < 0.06))?.id ?? "custom";

/** The smallest scale that fitting may choose. */
const LEAST_SCALE = 0.1;
/** Room that rounding may take. */
const SLACK = 0.02;

/** Width and height of the paper as it lies, in millimetres. */
export function paperSize(s: PageSetup): { width: number; height: number } {
  const [w, h] = SIZES[s.paper];
  return s.landscape ? { width: h, height: w } : { width: w, height: h };
}

/** Rows or columns from `from` to `to`, both on it. */
export interface Band { from: number; to: number }
/** The lines of one page along one axis; `lead` are the repeated ones before them. */
export interface PageBand extends Band { lead: Band | null }
export interface Plan {
  scale: number;
  rows: PageBand[];
  columns: PageBand[];
  /** The pages in the order they are printed, as places in `rows` and `columns`. */
  pages: { row: number; column: number }[];
}

/** What is printed along one axis. */
export interface AxisIn {
  band: Band;
  /** Grid pixels of a line; 0 when it is hidden. */
  size(line: number): number;
  /** Lines that start a new page. */
  breaks: number[];
  repeat: Band | null;
}

const total = (a: AxisIn, b: Band): number => { let n = 0; for (let i = b.from; i <= b.to; i++) n += a.size(i); return n; };

/** Repeated lines stand before the pages that start after them. */
const leadOf = (a: AxisIn, from: number): Band | null => (a.repeat && from > a.repeat.to ? a.repeat : null);

/** The pages along one axis, with `room` grid pixels on each. */
function split(a: AxisIn, room: number): PageBand[] {
  const out: PageBand[] = [];
  const breaks = a.breaks.filter((b) => b > a.band.from && b <= a.band.to).sort((x, y) => x - y);
  let next = 0, from = a.band.from, used = 0, left = room - (leadOf(a, from) ? total(a, a.repeat!) : 0);
  const close = (to: number) => {
    // A page of hidden lines only is no page.
    if (used > 0) out.push({ from, to, lead: leadOf(a, from) });
    from = to + 1;
    used = 0;
    left = room - (leadOf(a, from) ? total(a, a.repeat!) : 0);
  };
  for (let i = a.band.from; i <= a.band.to; i++) {
    if (breaks[next] === i) { next++; close(i - 1); }
    const size = a.size(i);
    // A line too long for any page is alone on one, and cut there.
    if (size > 0 && used > 0 && used + size > left + SLACK) close(i - 1);
    used += size;
  }
  close(a.band.to);
  return out;
}

/** Everything along an axis on one page, the repeated lines before it included. */
const whole = (a: AxisIn): number => total(a, a.band) + (leadOf(a, a.band.from) ? total(a, a.repeat!) : 0);

/** `headings` is the room the row numbers and the column letters take, in grid pixels. */
export function plan(setup: PageSetup, rows: AxisIn, columns: AxisIn, headings: { width: number; height: number }): Plan {
  const paper = paperSize(setup), m = setup.margins;
  const width = (paper.width - m.left - m.right) * MM, height = (paper.height - m.top - m.bottom) * MM;
  const head = setup.headings ? headings : { width: 0, height: 0 };
  let scale = setup.percent / 100;
  if (setup.fit !== "none") {
    const wide = whole(columns) + head.width;
    scale = Math.min(1, wide ? width / wide : 1);
    if (setup.fit === "page") { const tall = whole(rows) + head.height; scale = Math.min(scale, tall ? height / tall : 1); }
    // Rounded down, as a file keeps it, so that the last line still fits.
    scale = Math.max(LEAST_SCALE, Math.floor(scale * 1000) / 1000);
  }
  // A break has no place on what is fitted to one page.
  const r = split(setup.fit === "page" ? { ...rows, breaks: [] } : rows, height / scale - head.height);
  const c = split(setup.fit === "none" ? columns : { ...columns, breaks: [] }, width / scale - head.width);
  const pages = setup.over_then_down
    ? r.flatMap((_, row) => c.map((_, column) => ({ row, column })))
    : c.flatMap((_, column) => r.map((_, row) => ({ row, column })));
  return { scale, rows: r, columns: c, pages };
}

export const defaultSetup = (): PageSetup => ({
  area: null, paper: "a4", landscape: false, margins: { ...MARGINS[0].margins }, fit: "none", percent: 100, gridlines: false, headings: false,
  repeat_rows: null, repeat_columns: null, center_across: false, center_down: false, over_then_down: false,
  header: { left: "", center: "", right: "" }, footer: { left: "", center: "", right: "" }, row_breaks: [], column_breaks: [],
});

/** The words a header or footer can hold a place for. */
export const TOKENS = [
  { token: "{page}", label: "Page number" }, { token: "{pages}", label: "Number of pages" }, { token: "{sheet}", label: "Sheet name" },
  { token: "{workbook}", label: "Workbook name" }, { token: "{date}", label: "Date" },
] as const;

const text = (left: string, center: string, right: string) => ({ left, center, right });
/** Headers and footers to choose from; one without a label is shown as it reads. */
export const TEXTS = [
  { id: "none", label: "None", text: text("", "", "") },
  { id: "page", label: "", text: text("", "Page {page} of {pages}", "") },
  { id: "sheet", label: "", text: text("", "{sheet}", "") },
  { id: "workbook", label: "", text: text("", "{workbook}", "") },
  { id: "all", label: "", text: text("{workbook}", "{sheet}", "Page {page} of {pages}") },
  { id: "date", label: "", text: text("{date}", "", "Page {page} of {pages}") },
] as const;

export interface TokenValues { page: number; pages: number; sheet: string; workbook: string; date: string }
export const fillTokens = (text: string, v: TokenValues): string => text.replace(/\{(page|pages|sheet|workbook|date)\}/g, (_, k: keyof TokenValues) => String(v[k]));
