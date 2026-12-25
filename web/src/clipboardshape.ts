// What a table on the clipboard has besides values and formats: borders, column widths, and
// formulas written as A1. Read for `clipboardhtml.ts`; the HTML is as untrusted here.
import { columnIndex } from "./format";
import { referenceTokens } from "./references";

export type Declarations = Map<string, string>;
export interface Sides { top?: string; right?: string; bottom?: string; left?: string }

const PX: Record<string, number> = { px: 1, pt: 4 / 3, pc: 16, in: 96, cm: 96 / 2.54, mm: 96 / 25.4 };

/** A CSS length in pixels; a bare number is pixels too. */
export function pixels(value: string | null | undefined): number | null {
  const m = /^\s*(\d*\.?\d+)\s*(px|pt|pc|in|cm|mm)?\s*$/i.exec(value ?? "");
  return m ? Number(m[1]) * PX[(m[2] ?? "px").toLowerCase()] : null;
}

/** `1px solid #FF0000` as the server names a line (`thin #FF0000`), or null for no line. */
export function borderLine(value: string, color: (v: string) => string | null): string | null {
  let style = "", width = "", ink = "";
  for (const part of value.trim().toLowerCase().split(/\s+(?![^(]*\))/)) {
    if (/^(none|hidden|solid|dashed|dotted|double|hairline|dot-dash|dot-dot-dash|groove|ridge|inset|outset)$/.test(part)) style = part;
    else if (/^(thin|medium|thick)$/.test(part) || /^\d*\.?\d+[a-z]*$/.test(part)) width = part;
    else ink = color(part) ?? ink;
  }
  if (!style || style === "none" || style === "hidden") return null;
  const n = parseFloat(width), points = width.endsWith("pt");
  if (n === 0) return null;
  // In points a medium line is 1 and a thick one 1.5; in pixels they are 2 and 3.
  const size = /^[a-z]/.test(width) ? width : !width || n < (points ? 1 : 2) ? "thin" : n < (points ? 1.5 : 3) ? "medium" : "thick";
  const line = style === "double" ? "double" : style === "dotted" ? "dotted" : style === "hairline" ? "hair"
    : style === "dashed" ? (size === "thin" ? "dashed" : "mediumdashed") : style === "dot-dash" ? "dashdot" : style === "dot-dot-dash" ? "dashdotdot" : size;
  return ink && ink !== "#000000" ? `${line} ${ink}` : line;
}

/** The lines around a cell. */
export function borderSides(d: Declarations, color: (v: string) => string | null): Sides | null {
  const out: Sides = {}, all = d.get("border");
  for (const side of ["top", "right", "bottom", "left"] as const) {
    const own = d.get(`border-${side}`) ?? all;
    const line = own ? borderLine(own, color) : null;
    if (line) out[side] = line;
  }
  return Object.keys(out).length ? out : null;
}

/** Column widths from `<col>`, or from the cells of the first row; null for one not given. */
export function columnWidths(table: Element, columns: number, declared: (e: Element) => Declarations): (number | null)[] {
  const out: (number | null)[] = Array.from({ length: columns }, () => null);
  const width = (e: Element) => {
    const w = pixels(e.getAttribute("width")) ?? pixels(declared(e).get("width"));
    return w === null || w <= 0 ? null : Math.max(20, Math.min(2000, Math.round(w)));
  };
  const span = (e: Element, name: string) => Math.max(1, Math.min(1000, Math.floor(Number(e.getAttribute(name) ?? 1)) || 1));
  const cols = [...table.querySelectorAll("col")].filter((c) => c.closest("table") === table);
  let at = 0;
  for (const col of cols) {
    const w = width(col);
    for (let k = span(col, "span"); k > 0 && at < columns; k--) out[at++] = w;
  }
  if (cols.length) return out;
  const first = [...table.querySelectorAll("tr")].find((tr) => tr.closest("table") === table);
  for (const td of first?.children ?? []) {
    const n = span(td, "colspan");
    if (n === 1 && at < columns) out[at] = width(td);
    at += n;
  }
  return out;
}

/** Where the copied cells began, when the clipboard says so. */
export function copiedFrom(html: string): { row: number; column: number } | null {
  const m = /<x:RangeSelection>\s*\$?([A-Z]{1,3})\$?(\d{1,7})/i.exec(html);
  return m ? { row: Number(m[2]) - 1, column: columnIndex(m[1]) } : null;
}

/** An A1 formula in R1C1, relative to the cell it was in; null when that cell is not known and
 *  the formula has a relative address, or when it names whole rows or columns. */
export function toR1C1(formula: string, at: { row: number; column: number } | null): string | null {
  const bare = formula.replace(/"(?:[^"]|"")*"|'(?:[^']|'')*'/g, (s) => " ".repeat(s.length));
  if (/\$?\b[A-Za-z]{1,3}\s*:\s*\$?[A-Za-z]{1,3}\b(?!\s*\()/.test(bare.replace(/\$?[A-Za-z]{1,3}\$?\d+/g, "#")) || /(^|[^A-Za-z0-9$.])\$?\d+\s*:\s*\$?\d+/.test(bare)) return null;
  let out = "", last = 0;
  for (const t of referenceTokens(formula)) {
    if ((!t.absoluteRow || !t.absoluteColumn) && !at) return null;
    const row = t.absoluteRow ? `R${t.row + 1}` : `R[${t.row - at!.row}]`, column = t.absoluteColumn ? `C${t.column + 1}` : `C[${t.column - at!.column}]`;
    out += formula.slice(last, t.start) + row + column;
    last = t.end;
  }
  return out + formula.slice(last);
}

/** Whether an R1C1 formula in a block's cell reads only cells of that block: it then means the
 *  same wherever the block is pasted. */
export function staysInside(formula: string, row: number, column: number, rows: number, columns: number): boolean {
  const bare = formula.replace(/"(?:[^"]|"")*"/g, '""');
  if (bare.includes("!") || bare.includes("[#") || /[A-Za-z_]\w*\[(?!-?\d+\])/.test(bare)) return false;
  for (const m of bare.matchAll(/(?<![\w.])R(?:\[(-?\d+)\]|(\d+))?C(?:\[(-?\d+)\]|(\d+))?(?![\w.(])/gi)) {
    if (m[2] || m[4]) return false;
    const r = row + Number(m[1] ?? 0), c = column + Number(m[3] ?? 0);
    if (r < 0 || c < 0 || r >= rows || c >= columns) return false;
  }
  // Whole rows or columns (`C[1]:C[2]` alone, `R[1]`) reach out of the block.
  return !/(?<![\w.\]])(?:R|C)(?:\[-?\d+\]|\d+)(?!\s*C)(?![\w.(])/i.test(bare.replace(/(?<![\w.])R(?:\[-?\d+\]|\d+)?C(?:\[-?\d+\]|\d+)?/gi, "#"));
}
