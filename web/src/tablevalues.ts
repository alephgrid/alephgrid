// A Table's values on the clipboard (#226). A Table sends its dates, times and decimals as text; a
// sheet holds them as numbers. Here each becomes the number it is, by the kind of its column, and
// text stays text. What a Table takes back is the exact text.

import { rawText } from "./format";
import type { OutCell } from "./clipboardout";
import type { CellValue, Kind, PastedCell, PasteMode } from "./protocol";

/** A copied cell for a paste in this browser. `exact`: the text of a Table's date, time or decimal, as
 *  the Table has it. `value` is what a sheet reads: the same text, but for a time zone. */
export type ClipCell = PastedCell & { exact?: string };

const DAY = 86_400;
/** `2027-01-04`, `09:15:42`, or both; a zone only when it is UTC. No parts of a second: a sheet shows
 *  whole seconds and rounds, so 23:59:59.999 would be the next day there. */
const TIME = /^(?:(\d{4})-(\d\d)-(\d\d))?(?:(^| )(\d\d):(\d\d):(\d\d)(?:\+00(?::00)?)?)?$/;

/** `text` as a date or time of a sheet: its number and its format. Undefined for other text, and for
 *  what a sheet has no number for: days before 31 December 1899 or after 9999, `24:00:00`. */
export function sheetTime(text: string): { number: number; format: string } | undefined {
  const m = TIME.exec(text);
  if (!m || !text) return undefined;
  const [, y, mo, d, , h, mi, s] = m;
  let day = 0;
  if (y) {
    const at = Date.UTC(+y, +mo - 1, +d);
    // Not a year such as 0027, which would be read as 1927, nor a day such as 31 February.
    if (new Date(at).toISOString().slice(0, 10) !== `${y}-${mo}-${d}`) return undefined;
    day = at / 1000 / DAY + 25_569;
    if (day < 1) return undefined;
  }
  if (h === undefined) return { number: day, format: "yyyy-mm-dd" };
  if (+h > 23 || +mi > 59 || +s > 59) return undefined;
  return { number: day + (+h * 3600 + +mi * 60 + +s) / DAY, format: y ? "yyyy-mm-dd hh:mm:ss" : "hh:mm:ss" };
}

/** Whether a sheet gives all digits of this number of a Table back: it keeps 15. Zeros at the end count,
 *  but not those of a fraction. */
const fits = (text: string): boolean =>
  /^-?\d*\.?\d+$/.test(text) && text.replace(/(\.\d*?)0+$/, "$1").replace(/[-.]/g, "").replace(/^0+/, "").length <= 15;

/** A Table's value as a clipboard cell. `kind`: of its column. */
export function valueOut(v: CellValue, kind: Kind | undefined): OutCell {
  if (v === null) return { display: "", kind: "empty" };
  const display = rawText(v);
  if (typeof v === "boolean") return { display: display.toUpperCase(), kind: "boolean" };
  if (typeof v === "number") return { display, kind: "number", number: v };
  if (kind === "date" || kind === "datetime" || kind === "time") {
    const time = sheetTime(display);
    if (time) return { display, kind: "number", number: time.number, style: { num_fmt: time.format }, from: kind };
  }
  if ((kind === "int" || kind === "number") && fits(display)) return { display, kind: "number", number: Number(display), from: kind };
  return { display, kind: "text" };
}

/** The clipboard cell of a value that came `from` a Table's column, for a paste. */
export function tableClip(c: OutCell): ClipCell {
  return { value: c.display.replace(/\+00(:00)?$/, ""), ...(c.style ? { style: c.style } : {}), exact: c.display };
}

/** What a sheet gets of a copied cell. Values alone may go into a cell for text, so there a time with a
 *  zone stays its exact text. */
export function sheetCell({ exact, ...cell }: ClipCell, mode: PasteMode): PastedCell {
  return exact === undefined || exact === cell.value || mode === "all" || mode === "formats" ? cell : { value: exact, text: true };
}
