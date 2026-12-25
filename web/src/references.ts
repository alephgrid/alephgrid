import { MAX_SHEET_ROWS } from "./cache";
import { columnIndex, columnLetter } from "./format";
import type { SheetInfo } from "./protocol";

/** A1 reference editor, not an expression evaluator. Never rewrites quoted text or names. */
interface CellToken { start: number; end: number; row: number; column: number; absoluteRow: boolean; absoluteColumn: boolean; qualified: boolean }
const identifier = (c: string | undefined) => !!c && /[\p{L}\p{N}_.]/u.test(c);

export function referenceTokens(text: string): CellToken[] {
  if (!text.startsWith("=")) return [];
  const out: CellToken[] = [];
  for (let i = 1; i < text.length;) {
    const ch = text[i];
    if (ch === '"' || ch === "'") {
      const quote = ch; i++;
      while (i < text.length) {
        if (text[i++] === quote) { if (text[i] === quote) { i++; continue; } break; }
      }
      continue;
    }
    if (ch === '[') { const end = text.indexOf(']', i + 1); i = end < 0 ? text.length : end + 1; continue; }
    if (identifier(text[i - 1]) || text[i - 1] === '$') { i++; continue; }
    const m = /^(\$?)([A-Za-z]{1,3})(\$?)([1-9][0-9]*)/.exec(text.slice(i));
    if (!m || identifier(text[i + m[0].length]) || /[(!]/.test(text.slice(i + m[0].length).trimStart()[0] ?? "")) { i++; continue; }
    const column = columnIndex(m[2]) + 1;
    const row = Number(m[4]);
    if (column <= 16384 && row <= MAX_TABLE_ROWS) out.push({ start: i, end: i + m[0].length, row: row - 1, column: column - 1, absoluteRow: !!m[3], absoluteColumn: !!m[1], qualified: text[i - 1] === '!' });
    i += m[0].length;
  }
  return out;
}

export function lockReferences(text: string, start: number, end = start): { text: string; start: number; end: number } | null {
  const tokens = referenceTokens(text).filter(t => start === end ? t.start <= start && t.end >= start : t.start < end && t.end > start);
  if (!tokens.length) return null;
  let result = text, delta = 0;
  for (const t of tokens) {
    const letters = text.slice(t.start, t.end).replace(/[$0-9]/g, "");
    // Relative → both absolute → row absolute → column absolute → relative.
    const [col, row] = !t.absoluteColumn && !t.absoluteRow ? [true, true]
      : t.absoluteColumn && t.absoluteRow ? [false, true]
      : t.absoluteRow ? [true, false] : [false, false];
    const replacement = `${col ? '$' : ''}${letters}${row ? '$' : ''}${t.row + 1}`;
    result = result.slice(0, t.start + delta) + replacement + result.slice(t.end + delta);
    delta += replacement.length - (t.end - t.start);
  }
  return { text: result, start: tokens[0].start, end: tokens[tokens.length - 1].end + delta };
}

export function applyReferenceLock(input: HTMLTextAreaElement): boolean {
  const changed = lockReferences(input.value, input.selectionStart ?? 0, input.selectionEnd ?? 0);
  if (!changed) return false;
  input.value = changed.text;
  input.setSelectionRange(changed.start, changed.end);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  return true;
}

/** Replace a selected reference or insert an operand; never splice into literals/names. */
export function referenceInsertion(text: string, start: number, end: number): { start: number; end: number } | null {
  if (!text.startsWith("=")) return null;
  let quote = "";
  for (let i = 1; i < start; i++) {
    if (quote && text[i] === quote && text[i + 1] === quote) { i++; continue; }
    if (quote && text[i] === quote) quote = "";
    else if (!quote && (text[i] === '"' || text[i] === "'")) quote = text[i];
  }
  if (quote) return null;
  const refs = referenceTokens(text);
  const selected = refs.filter(t => start === end ? t.start <= start && t.end >= start : t.start < end && t.end > start);
  if (selected.length) {
    const first = selected[0], last = selected[selected.length - 1];
    if (start >= first.start && end <= last.end && /^\$?[A-Za-z]+\$?\d+(?:\s*:\s*\$?[A-Za-z]+\$?\d+)?$/.test(text.slice(first.start, last.end)) && !first.qualified) return { start: first.start, end: last.end };
  }
  if (start === end && /[=(,+\-*/^&<>:]\s*$/.test(text.slice(0, start))) return { start, end };
  return null;
}

/** Rows a Table's addresses go down to; ordinary cells stop at MAX_SHEET_ROWS. */
const MAX_TABLE_ROWS = 2_000_000_000;

export interface ReferenceRange { r0: number; c0: number; r1: number; c1: number }
/** Where a formula is read: the sheet it belongs to, the sheet on screen, and all sheets. */
interface ReferencePlace { home: number; shown: number; sheets: SheetInfo[] }

/** The ranges `text` refers to. With `place`, those on the sheet on screen, whole columns
 *  (`G:G`) and columns of Tables (`flights[fare]`) included. */
export function referenceRanges(text: string, place?: ReferencePlace): ReferenceRange[] {
  if (place) return placedReferences(text, place).flatMap((t) => t.range ?? []);
  const tokens = referenceTokens(text), ranges = [];
  for (let i = 0; i < tokens.length && ranges.length < 128; i++) {
    const a = tokens[i]; let b = a;
    if (tokens[i + 1] && /^\s*:\s*$/.test(text.slice(a.end, tokens[i + 1].start))) b = tokens[++i];
    if (a.qualified || b.qualified) continue;
    ranges.push({ r0: Math.min(a.row, b.row), c0: Math.min(a.column, b.column), r1: Math.max(a.row, b.row), c1: Math.max(a.column, b.column) });
  }
  return ranges;
}

const COLUMN_NAME = "\\[((?:'.|[^\\[\\]'])*)\\]";
const REFERENCE = new RegExp([
  '"(?:[^"]|"")*"',
  // Table[column] and Table[[first]:[last]]
  `(?<![\\p{L}\\p{N}_.])(?<table>[\\p{L}_][\\p{L}\\p{N}_.]*)(?:${COLUMN_NAME}|\\[\\s*${COLUMN_NAME}\\s*(?::\\s*${COLUMN_NAME}\\s*)?\\])`,
  // Sheet!A1:B2, A1, A:B
  "(?<![\\p{L}\\p{N}_.!'$])(?:(?:'(?<quoted>(?:[^']|'')+)'|(?<sheet>[\\p{L}\\p{N}_.]+))!)?\\$?(?:(?<c0>[A-Za-z]{1,3})\\$?(?<r0>[1-9][0-9]{0,9})(?:\\s*:\\s*\\$?(?<c1>[A-Za-z]{1,3})\\$?(?<r1>[1-9][0-9]{0,9}))?|(?<w0>[A-Za-z]{1,3}):\\$?(?<w1>[A-Za-z]{1,3}))(?![\\p{L}\\p{N}_.(!\\[])",
].join("|"), "gu");

/** A reference as it stands in a formula. `hue` counts the different references of the whole
 *  formula; `range` is where it lies on the sheet on screen, if it is there. */
export interface ReferenceToken { start: number; end: number; text: string; hue: number; range?: ReferenceRange }

export function placedReferences(text: string, { home, shown, sheets }: ReferencePlace): ReferenceToken[] {
  if (!text.startsWith("=")) return [];
  const out: ReferenceToken[] = [], hues = new Map<string, number>();
  const add = (at: number, words: string, range?: ReferenceRange) => {
    const key = words.replace(/[$\s]/g, "").toLowerCase();
    if (!hues.has(key)) hues.set(key, hues.size % 4);
    out.push({ start: at, end: at + words.length, text: words, hue: hues.get(key)!, ...(range ? { range } : {}) });
  };
  const tables = sheets.find((s) => s.index === shown)?.tables ?? [];
  const plain = (name: string) => name.replace(/'(.)/g, "$1").trim().toLowerCase();
  for (const m of text.matchAll(REFERENCE)) {
    if (out.length === 128) break;
    const g = m.groups!;
    if (g.table) {
      const table = tables.find((t) => t.name.toLowerCase() === g.table.toLowerCase());
      const at = (name: string) => table!.columns.findIndex((c) => c.name.toLowerCase() === plain(name));
      const first = m[2] ?? m[3];
      if (!table) { if (sheets.some((s) => s.tables?.some((t) => t.name.toLowerCase() === g.table.toLowerCase()))) add(m.index, m[0]); continue; }
      const a = at(first), b = m[4] === undefined ? a : at(m[4]);
      if (a < 0 || b < 0) continue;
      add(m.index, m[0], table.row_count ? { r0: 1, r1: table.row_count, c0: table.column_start + Math.min(a, b), c1: table.column_start + Math.max(a, b) } : undefined);
      continue;
    }
    if (!g.c0 && !g.w0) continue;
    const name = g.quoted?.replace(/''/g, "'") ?? g.sheet;
    const on = name === undefined ? home : sheets.find((s) => s.name.toLowerCase() === name.toLowerCase())?.index;
    if (on === undefined) continue;
    const a = columnIndex(g.c0 ?? g.w0), b = columnIndex(g.c1 ?? g.w1 ?? g.c0);
    const top = g.w0 ? 0 : Number(g.r0) - 1, bottom = g.w0 ? MAX_TABLE_ROWS - 1 : Number(g.r1 ?? g.r0) - 1;
    if (Math.max(a, b) >= 16384 || Math.max(top, bottom) >= MAX_TABLE_ROWS) continue;
    add(m.index, m[0], on === shown ? { r0: Math.min(top, bottom), r1: Math.max(top, bottom), c0: Math.min(a, b), c1: Math.max(a, b) } : undefined);
  }
  return out;
}

/** A range as a person writes it: `A1`, `A1:B4`, or `A:B` for whole columns. */
export function rangeAddress(r: ReferenceRange): string {
  if (r.r0 === 0 && r.r1 >= MAX_SHEET_ROWS - 1) return `${columnLetter(r.c0)}:${columnLetter(r.c1)}`;
  const a = `${columnLetter(r.c0)}${r.r0 + 1}`, b = `${columnLetter(r.c1)}${r.r1 + 1}`;
  return a === b ? a : `${a}:${b}`;
}

/** `flights[fare]`, every record of a Table's column; null when the Table's name cannot be
 *  written that way. */
export function columnReference(table: string, column: string): string | null {
  return /^[\p{L}_][\p{L}\p{N}_.]*$/u.test(table) ? `${table}[${column.replace(/['[\]#@]/g, "'$&")}]` : null;
}
