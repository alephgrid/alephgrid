// How the text of a formatted cell is drawn: its font, and what a plain line of text does not
// do (wrapped, turned, filled, justified or shrunk text). The grid draws plain lines itself.

import type { CellStyle } from "./protocol";

/** Fonts to choose from. The names are those spreadsheet files use; a machine without one of
 *  them shows the next in line. The first is the workbook's own. */
export const FONTS: { name: string; label: string; stack: string }[] = [
  { name: "", label: "Default", stack: "" },
  { name: "Source Serif 4", label: "Source Serif", stack: `"Source Serif 4", Georgia, serif` },
  { name: "Geist Mono", label: "Geist Mono", stack: `"Geist Mono", ui-monospace, Menlo, Consolas, monospace` },
  { name: "Arial", label: "Arial", stack: "Arial, Helvetica, sans-serif" },
  { name: "Calibri", label: "Calibri", stack: "Calibri, Carlito, Arial, sans-serif" },
  { name: "Cambria", label: "Cambria", stack: "Cambria, Caladea, Georgia, serif" },
  { name: "Consolas", label: "Consolas", stack: "Consolas, Menlo, monospace" },
  { name: "Courier New", label: "Courier New", stack: `"Courier New", Courier, monospace` },
  { name: "Georgia", label: "Georgia", stack: "Georgia, serif" },
  { name: "Tahoma", label: "Tahoma", stack: "Tahoma, Verdana, sans-serif" },
  { name: "Times New Roman", label: "Times New Roman", stack: `"Times New Roman", Times, serif` },
  { name: "Trebuchet MS", label: "Trebuchet", stack: `"Trebuchet MS", sans-serif` },
  { name: "Verdana", label: "Verdana", stack: "Verdana, Tahoma, sans-serif" },
];

/** The CSS family of a font's name; `own` is the grid's. */
export function fontStack(name: string | undefined, own: string): string {
  if (!name) return own;
  const known = FONTS.find((f) => f.name === name);
  if (known) return known.stack || own;
  // A file's font: only a name, never anything else that CSS would read.
  return /^[\p{L}\p{N} _.&+()@-]+$/u.test(name) ? `"${name}", ${own}` : own;
}

/** Written top to bottom, one letter under another. */
export const STACKED = 255;
const PAD = 8, STEP = 9, SMALL = 0.7, LINE = 1.25;
const MAX_LINES = 200;

/** The room before a cell's text: the usual, and its indent. */
export const textPad = (st: CellStyle | undefined): number => PAD + (st?.indent ?? 0) * STEP;

/** Raised and lowered text is smaller. */
export const scriptSize = (st: CellStyle | undefined, size: number): number => (st?.script ? Math.max(6, Math.round(size * SMALL)) : size);
/** How far it stands from the line, down. */
export const scriptShift = (st: CellStyle | undefined, size: number): number => (st?.script === "super" ? -Math.round(size * 0.35) : st?.script === "sub" ? Math.round(size * 0.18) : 0);

/** Whether the text needs more than one plain line at the cell's side. */
export const isShaped = (st: CellStyle | undefined): boolean =>
  !!st && (!!st.wrap || !!st.rotation || !!st.shrink || st.h === "fill" || st.h === "justify" || st.h === "distributed");

const withSize = (font: string, size: number) => font.replace(/\d+(\.\d+)?px/, `${size}px`);

const wrapped = new Map<string, string[]>();

/** `text` in lines of at most `width`, broken between words, and inside one that is longer. */
export function wrapText(ctx: CanvasRenderingContext2D, text: string, width: number): string[] {
  const key = `${ctx.font}|${Math.round(width)}|${text}`;
  const known = wrapped.get(key);
  if (known) return known;
  const out: string[] = [];
  const fits = (t: string) => ctx.measureText(t).width <= width;
  for (const paragraph of text.slice(0, 20_000).split("\n")) {
    let line = "";
    for (const word of paragraph.split(/(?<=\s)/)) {
      if (out.length >= MAX_LINES) break;
      if (fits((line + word).trimEnd())) { line += word; continue; }
      if (line.trim()) { out.push(line.trimEnd()); line = ""; }
      let rest = word;
      while (rest.length > 1 && !fits(rest.trimEnd()) && out.length < MAX_LINES) {
        let lo = 1, hi = rest.length;
        while (lo < hi) { const mid = (lo + hi + 1) >> 1; if (fits(rest.slice(0, mid))) lo = mid; else hi = mid - 1; }
        out.push(rest.slice(0, lo));
        rest = rest.slice(lo);
      }
      line = rest;
    }
    out.push(line.trimEnd());
  }
  if (wrapped.size > 2_000) wrapped.clear();
  wrapped.set(key, out);
  return out;
}

/** The box a turned line needs. */
function turnedBox(width: number, size: number, degrees: number): { w: number; h: number } {
  const a = Math.abs(degrees) * Math.PI / 180, line = size * LINE;
  return { w: width * Math.cos(a) + line * Math.sin(a), h: width * Math.sin(a) + line * Math.cos(a) };
}

interface TextBox { x: number; y: number; w: number; h: number; align: "left" | "center" | "right"; size: number }

/** Draw a shaped text into its cell. The context has the font, the ink and the clip. */
export function drawShaped(ctx: CanvasRenderingContext2D, text: string, st: CellStyle, box: TextBox): void {
  const { x, y, w, h } = box;
  const pad = textPad(st), font = ctx.font;
  let { align, size } = box;
  if (st.h === "left" || st.h === "center" || st.h === "right") align = st.h;
  const room = Math.max(4, w - PAD - (align === "center" ? PAD : pad));
  const left = align === "right" ? x + PAD : x + (align === "center" ? PAD : pad);
  ctx.textBaseline = "alphabetic";
  ctx.textAlign = "left";
  const place = (width: number) => (align === "right" ? left + room - width : align === "center" ? left + (room - width) / 2 : left);
  const topOf = (height: number) => (st.v === "top" || st.v === "justify" ? y + 3 : st.v === "center" || st.v === "distributed" ? y + (h - height) / 2 : y + h - height - 3);

  if (st.rotation === STACKED) {
    const step = Math.round(size * 1.1), letters = [...text].slice(0, 500);
    // Text taller than its cell starts at the top, so its beginning shows.
    let ty = Math.max(y + 3, topOf(letters.length * step)) + size * 0.85;
    ctx.textAlign = "center";
    const cx = align === "right" ? x + w - pad - size / 2 : align === "center" ? x + w / 2 : x + pad + size / 2;
    for (const letter of letters) { if (ty - size > y + h) break; ctx.fillText(letter, cx, ty); ty += step; }
  } else if (st.rotation) {
    const width = ctx.measureText(text).width, turned = turnedBox(width, size, st.rotation);
    const cx = place(turned.w) + turned.w / 2, cy = topOf(turned.h) + turned.h / 2;
    ctx.save();
    ctx.translate(Math.round(cx), Math.round(cy));
    ctx.rotate(-st.rotation * Math.PI / 180);
    ctx.fillText(text, -width / 2, size * 0.35);
    rules(ctx, st, -width / 2, Math.round(size * 0.35), width, size);
    ctx.restore();
  } else {
    let lines: string[];
    if (st.wrap || st.h === "justify" || st.h === "distributed") lines = wrapText(ctx, text, room);
    else {
      let line = text, width = ctx.measureText(line).width;
      if (st.h === "fill" && width > 0 && width <= room) line = line.repeat(Math.min(1_000, Math.max(1, Math.floor(room / width))));
      else if (st.shrink && width > room) { size = Math.max(5, Math.floor(size * room / width * 2) / 2); ctx.font = withSize(font, size); }
      lines = [line];
    }
    const step = Math.round(size * LINE);
    let ty = Math.max(lines.length > 1 ? y + 2 : -Infinity, lines.length > 1 ? topOf(lines.length * step) : st.v === "top" ? y + 3 : st.v === "center" ? y + (h - step) / 2 : y + h - step - 3);
    // A single line stands where a plain one does.
    if (lines.length === 1 && h <= 28) ty = y + (h - step) / 2;
    ty += Math.round(size * 0.95);
    for (const [i, line] of lines.entries()) {
      // A line that has no room left would run into the row below.
      if (i && ty > y + h) break;
      const width = ctx.measureText(line).width, words = line.split(/\s+/).filter(Boolean);
      const spread = words.length > 1 && (st.h === "distributed" || (st.h === "justify" && i < lines.length - 1));
      if (spread) {
        const gap = (room - words.reduce((n, s) => n + ctx.measureText(s).width, 0)) / (words.length - 1);
        let wx = left;
        for (const word of words) { ctx.fillText(word, wx, ty); wx += ctx.measureText(word).width + gap; }
      } else ctx.fillText(line, place(width), ty + scriptShift(st, size));
      rules(ctx, st, spread ? left : place(width), Math.round(ty), spread ? room : width, size);
      ty += step;
    }
  }
  ctx.font = font;
}

/** Underline (one or two lines) and strikethrough. */
export function rules(ctx: CanvasRenderingContext2D, st: CellStyle, x: number, y: number, width: number, size: number): void {
  if (st.u) ctx.fillRect(x, y + 2, width, 1);
  if (st.uu) ctx.fillRect(x, y + 4, width, 1);
  if (st.s) ctx.fillRect(x, y - Math.round(size * 0.27), width, 1);
}

/** The height a row needs to show `text` in a cell of this format and width. */
export function neededHeight(ctx: CanvasRenderingContext2D, text: string, st: CellStyle | undefined, width: number, own: string): number {
  const size = Math.min(st?.size ?? 13, 96);
  ctx.save();
  ctx.font = `${st?.i ? "italic " : ""}${st?.b ? "600 " : ""}${size}px ${fontStack(st?.font, own)}`;
  let h = size * 1.5 + 4;
  if (st?.rotation === STACKED) h = [...text].slice(0, 60).length * Math.round(size * 1.1) + 8;
  else if (st?.rotation) h = turnedBox(ctx.measureText(text).width, size, st.rotation).h + 8;
  else if (st?.wrap || st?.h === "justify" || st?.h === "distributed") {
    const lines = wrapText(ctx, text, Math.max(4, width - PAD - textPad(st))).length;
    if (lines > 1) h = lines * Math.round(size * LINE) + 6;
  }
  ctx.restore();
  // The tallest row a spreadsheet file holds.
  return Math.min(545, Math.ceil(h));
}

/** The colour of a cell's text: its own, or red where its number format asks for that on a
 *  negative number (which has its minus or brackets as well). */
export function cellInk(st: CellStyle | undefined, text: string, red: string): string | undefined {
  const second = st?.num_fmt?.split(";")[1];
  return second && /\[red\]/i.test(second) && /^[^\d]*[-−(]/.test(text) ? red : st?.color;
}
