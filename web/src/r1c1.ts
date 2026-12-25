// Formulas in R1C1 notation, for a person who chose to see them so: `RC[-1]` is the cell to the
// left, `R1C1` is `$A$1`. Only references are rewritten; text in quotes, sheet names, columns of
// Tables, numbers and names stay. The engine reads A1: what is typed is turned into it here. The
// same rules as `sheets/r1c1.rs`, which reads R1C1 formulas pasted from other spreadsheets.
import { MAX_SHEET_ROWS } from "./cache";
import { columnIndex, columnLetter } from "./format";

const MAX_COLUMNS = 16_384;
const NAME = /[\p{L}\p{N}_.\\?]/u;

/** Copies the parts of a formula that hold no references; gives the rest to `take`, which
 *  answers with the new text and where it ends, or null for a name to copy. */
function rewrite(formula: string, take: (at: number) => [string, number] | null): string {
  let out = "", i = 0;
  while (i < formula.length) {
    const ch = formula[i];
    let end = i + 1;
    if (ch === '"' || ch === "'") {
      while (end < formula.length) {
        if (formula[end++] !== ch) continue;
        if (formula[end] !== ch) break;
        end++;
      }
    } else if (ch === "[") {
      for (let depth = 1; end < formula.length && depth; end++) depth += formula[end] === "[" ? 1 : formula[end] === "]" ? -1 : 0;
    } else {
      // Sheets from one to another, `Q1:Q4!`: names, though they may look like cells.
      const sheets = formula[i - 1] === "!" ? null : /^[\p{L}_][\p{L}\p{N}_.]*:[\p{L}_][\p{L}\p{N}_.]*!/u.exec(formula.slice(i));
      if (sheets) { out += sheets[0]; i += sheets[0].length; continue; }
      const taken = take(i);
      if (taken) { out += taken[0]; i = taken[1]; continue; }
      if (/[\d.]/.test(ch)) end = i + (/^[\d.]+(?:[eE][+-]?\d+)?/.exec(formula.slice(i))?.[0].length ?? 1);
      else if (NAME.test(ch)) while (end < formula.length && NAME.test(formula[end])) end++;
    }
    out += formula.slice(i, end);
    i = end;
  }
  return out;
}

/** Whether a reference that ends at `at` runs on into a name, a function or a sheet's name. */
const runsOn = (text: string, at: number) => at < text.length && (NAME.test(text[at]) || text[at] === "(" || text[at] === "!");

const coordinate = (letter: string, absolute: boolean, to: number, from: number) =>
  absolute ? `${letter}${to + 1}` : to === from ? letter : `${letter}[${to - from}]`;

/** `formula` of the cell (`r`, `c`) as it is written in R1C1. Text that is no formula stays. */
export function toR1C1(formula: string, r: number, c: number): string {
  if (!formula.startsWith("=")) return formula;
  // Whole columns and rows always show their number: a bare `C` would be a name.
  const line = (letter: string, dollar: string, to: number, from: number) => (dollar ? `${letter}${to + 1}` : `${letter}[${to - from}]`);
  return rewrite(formula, (i) => {
    const rest = formula.slice(i);
    let m = /^(\$?)([A-Za-z]{1,3})(\$?)([1-9]\d{0,9})/.exec(rest);
    if (m && !runsOn(formula, i + m[0].length)) {
      const column = columnIndex(m[2]), row = Number(m[4]) - 1;
      if (column < MAX_COLUMNS) return [coordinate("R", !!m[3], row, r) + coordinate("C", !!m[1], column, c), i + m[0].length];
    }
    m = /^(\$?)([A-Za-z]{1,3}):(\$?)([A-Za-z]{1,3})/.exec(rest);
    if (m && !runsOn(formula, i + m[0].length) && columnIndex(m[2]) < MAX_COLUMNS && columnIndex(m[4]) < MAX_COLUMNS)
      return [`${line("C", m[1], columnIndex(m[2]), c)}:${line("C", m[3], columnIndex(m[4]), c)}`, i + m[0].length];
    m = /^(\$?)([1-9]\d*):(\$?)([1-9]\d*)/.exec(rest);
    if (m && !runsOn(formula, i + m[0].length)) return [`${line("R", m[1], Number(m[2]) - 1, r)}:${line("R", m[3], Number(m[4]) - 1, r)}`, i + m[0].length];
    return null;
  });
}

const PART = String.raw`(?:\[([+-]?\d{1,9})\]|(\d{1,9}))?`;
const CELL = new RegExp(`^R${PART}C${PART}`, "i"), LINE = new RegExp(`^([RC])${PART}`, "i");

/** What was typed in the cell (`r`, `c`) in R1C1, in A1. Throws, with words for the person, when
 *  a reference falls off the sheet. */
export function toA1(formula: string, r: number, c: number): string {
  if (!formula.trimStart().startsWith("=")) return formula;
  const at = (relative: string | undefined, absolute: string | undefined, from: number, rows: boolean): string => {
    const to = absolute !== undefined ? Number(absolute) - 1 : from + Number(relative ?? 0);
    if (to < 0 || to >= (rows ? MAX_SHEET_ROWS : MAX_COLUMNS)) throw new Error(`The formula refers to a ${rows ? "row" : "column"} outside the sheet`);
    return `${absolute !== undefined ? "$" : ""}${rows ? to + 1 : columnLetter(to)}`;
  };
  return rewrite(formula, (i) => {
    const rest = formula.slice(i);
    let m = CELL.exec(rest);
    if (m && !runsOn(formula, i + m[0].length)) return [at(m[3], m[4], c, false) + at(m[1], m[2], r, true), i + m[0].length];
    // A whole row or column, alone or to another: `C1` is all of column 1. A bare `R` is a name.
    m = LINE.exec(rest);
    if (!m || m[0].length === 1 || runsOn(formula, i + m[0].length)) return null;
    const rows = m[1].toUpperCase() === "R", first = at(m[2], m[3], rows ? r : c, rows), end = i + m[0].length;
    const n = formula[end] === ":" ? LINE.exec(formula.slice(end + 1)) : null;
    if (n && n[0].length > 1 && (n[1].toUpperCase() === "R") === rows && !runsOn(formula, end + 1 + n[0].length))
      return [`${first}:${at(n[2], n[3], rows ? r : c, rows)}`, end + 1 + n[0].length];
    return [`${first}:${first}`, end];
  });
}

/** An address as the name box shows it: `R3C2`. */
export const addressR1C1 = (r: number, c: number): string => `R${r + 1}C${c + 1}`;
