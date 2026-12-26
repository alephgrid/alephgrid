// How a column of numbers is written while nobody chose a format for it: the same in the grid and
// in the first rows that Get data shows.

import { displayValue } from "./presentation";
import type { CellValue, Column, DisplayFormat } from "./protocol";

/** Columns of whole numbers that name something instead of counting it: "2,026" is no year. */
export const NAMES_SOMETHING = /(^|[^a-z])(id|ids|key|year|yr|zip|zipcode|postcode|postal|code|phone|tel|fax|no|nr|num|number|sku|ean|isbn|pin)$/;

/** How many decimals a column shows, and the most it may show. */
export interface Decimals { digits: number; most: number }

/** As many decimals as the values have, at most two, or three where all are below one; `known` is
 *  what was learned from others of the column. */
export function decimalsOf(values: Iterable<CellValue | undefined>, known?: Decimals): Decimals | undefined {
  let digits = known?.digits ?? 0, small = true, seen = false;
  for (const v of values) {
    if (v === null || v === undefined || typeof v === "boolean") continue;
    const n = Number(v);
    if (!Number.isFinite(n)) continue;
    seen = true;
    if (Math.abs(n) >= 1) small = false;
    while (digits < 3 && Math.abs(Number(n.toFixed(digits)) - n) > Math.abs(n) * 1e-12) digits++;
  }
  return seen ? { digits, most: known?.most ?? (small ? 3 : 2) } : known;
}

/** The format such a column has; undefined for the ones that are written as they are. */
export function plainFormat(col: Pick<Column, "name" | "kind">, known?: Decimals): DisplayFormat | undefined {
  const plain = (decimals: number): DisplayFormat => ({ kind: "number", decimals, locale: "en-US", timezone: "UTC" });
  if (col.kind === "int") return NAMES_SOMETHING.test(col.name.toLowerCase()) ? undefined : plain(0);
  if (col.kind !== "number") return undefined;
  return plain(known ? Math.min(known.digits, known.most) : 0);
}

/** A number as a column writes it by default: very large and very small ones keep their own form. */
export function plainText(v: CellValue, col: Column, f: DisplayFormat | undefined): string {
  const n = Math.abs(Number(v));
  if (!f || (n >= 1e15 && col.kind === "number") || (n !== 0 && n < 0.5 * 10 ** -f.decimals)) return displayValue(v, col);
  return displayValue(v, col, f);
}
