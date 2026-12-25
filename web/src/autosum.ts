// AutoSum: which cells a total of the selection would read, and where it goes.
import type { Cell, Range } from "./grid";
import { rangeAddress } from "./references";

export type Total = "SUM" | "AVERAGE" | "COUNT" | "COUNTA" | "MAX" | "MIN";
export const TOTALS: { total: Total; label: string }[] = [
  { total: "SUM", label: "Sum" }, { total: "AVERAGE", label: "Average" }, { total: "COUNT", label: "Count numbers" }, { total: "COUNTA", label: "Count all" },
  { total: "MIN", label: "Min" }, { total: "MAX", label: "Max" },
];

export interface SumSource {
  /** Whether an ordinary cell holds something. */
  filled(r: number, c: number): boolean;
  number(r: number, c: number): boolean;
  /** The far end of the filled cells from `from` in a direction. */
  edge(from: Cell, dr: number, dc: number): Promise<Cell | null>;
}

/** One total for the block above `at`, or else the one to its left; null without either. */
export async function totalAt(at: Cell, of: SumSource): Promise<Range | null> {
  for (const [dr, dc] of [[-1, 0], [0, -1]] as const) {
    const near = { r: at.r + dr, c: at.c + dc };
    if (near.r < 0 || near.c < 0 || !of.number(near.r, near.c)) continue;
    const next = { r: near.r + dr, c: near.c + dc };
    let far = next.r >= 0 && next.c >= 0 && of.filled(next.r, next.c) ? await of.edge(near, dr, dc) ?? near : near;
    // The heading of the block is not one of its numbers.
    if ((far.r !== near.r || far.c !== near.c) && of.filled(far.r, far.c) && !of.number(far.r, far.c)) far = { r: far.r - dr, c: far.c - dc };
    return { r0: far.r, c0: far.c, r1: near.r, c1: near.c };
  }
  return null;
}

/** Totals of a selection of several cells: in its empty last row or column, or else under its
 *  columns (after it, for one row). */
export function totalsOf(s: Range, of: SumSource): { at: Cell; range: Range }[] {
  const empty = (r0: number, r1: number, c0: number, c1: number) => {
    for (let r = r0; r <= r1; r++) for (let c = c0; c <= c1; c++) if (of.filled(r, c)) return false;
    return true;
  };
  const rows = s.r1 > s.r0, columns = s.c1 > s.c0;
  const lastRow = rows && empty(s.r1, s.r1, s.c0, s.c1), lastColumn = columns && empty(s.r0, lastRow ? s.r1 - 1 : s.r1, s.c1, s.c1);
  const out: { at: Cell; range: Range }[] = [];
  const down = (at: number, r1: number, c1: number) => {
    for (let c = s.c0; c <= c1; c++) if (!empty(s.r0, Math.min(r1, s.r0 + 2_000), c, c)) out.push({ at: { r: at, c }, range: { r0: s.r0, r1, c0: c, c1: c } });
  };
  const across = (at: number, c1: number, r1: number) => {
    for (let r = s.r0; r <= r1; r++) if (!empty(r, r, s.c0, c1)) out.push({ at: { r, c: at }, range: { r0: r, r1: r, c0: s.c0, c1 } });
  };
  if (lastColumn) across(s.c1, s.c1 - 1, lastRow ? s.r1 - 1 : s.r1);
  if (lastRow) down(s.r1, s.r1 - 1, s.c1);
  if (!out.length) {
    if (!rows) across(s.c1 + 1, s.c1, s.r1); else down(s.r1 + 1, s.r1, s.c1);
  }
  return out;
}

export const totalFormula = (total: Total, range: Range | null): string => `=${total}(${range ? rangeAddress(range) : ""})`;
