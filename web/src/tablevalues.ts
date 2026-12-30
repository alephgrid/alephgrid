// A Table's values on the clipboard (#226). A Table sends its dates, times and decimals as text; a
// sheet holds them as numbers. Here each becomes the number it is, by the kind of its column, and
// text stays text. What a Table takes back is the exact text.

import { rawText } from "./format";
import type { OutCell } from "./clipboardout";
import type { CellValue, Kind, PastedCell } from "./protocol";

/** A copied cell for a paste in this browser. `exact`: its text for a Table, where that is more than
 *  a sheet can hold or reads otherwise than `value`. It is not sent to the server as it is. */
export type ClipCell = PastedCell & { exact?: string };

/** A date or a time of the database as a sheet holds it: its number, its format, and how it is typed
 *  there, which is to the second. */
export interface SheetTime { number: number; format: string; typed: string }

const DAY = 86_400;
/** `2027-01-04`, `09:15:42`, or both, with parts of a second; a zone only when it is UTC. */
const TIME = /^(?:(\d{4})-(\d\d)-(\d\d))?(?:(^| )(\d\d):(\d\d):(\d\d)(\.\d+)?(?:\+00(?::00)?)?)?$/;

/** `text` as a date or time of a sheet. Undefined for other text, and for days and times that a
 *  sheet has no number for: before 31 December 1899, after 9999, `24:00:00`. */
export function sheetTime(text: string): SheetTime | undefined {
  const m = TIME.exec(text);
  if (!m || !text) return undefined;
  const [, y, mo, d, , h, mi, s, part] = m;
  let day = 0;
  if (y) {
    const at = Date.UTC(+y, +mo - 1, +d);
    // Not a year such as 0027, which would be read as 1927, nor a day such as 31 February.
    if (new Date(at).toISOString().slice(0, 10) !== `${y}-${mo}-${d}`) return undefined;
    day = at / 1000 / DAY + 25_569;
    if (day < 1) return undefined;
  }
  if (h === undefined) return { number: day, format: "yyyy-mm-dd", typed: text };
  if (+h > 23 || +mi > 59 || +s > 59) return undefined;
  const clock = `${h}:${mi}:${s}`;
  return {
    number: day + (+h * 3600 + +mi * 60 + +s + Number(part ?? 0)) / DAY,
    format: y ? "yyyy-mm-dd hh:mm:ss" : "hh:mm:ss",
    typed: y ? `${y}-${mo}-${d} ${clock}` : clock,
  };
}

/** Whether a sheet can hold this number of a Table without losing digits: it keeps 15 of them. */
const fits = (text: string): boolean =>
  /^-?\d*\.?\d+$/.test(text) && text.replace(/[-.]/g, "").replace(/^0+|0+$/g, "").length <= 15;

/** A Table's value as a clipboard cell. `kind`: of its column. */
export function valueOut(v: CellValue, kind: Kind | undefined): OutCell {
  if (v === null) return { display: "", kind: "empty" };
  const display = rawText(v);
  if (typeof v === "boolean") return { display: display.toUpperCase(), kind: "boolean" };
  if (typeof v === "number") return { display, kind: "number", number: v };
  if (kind === "date" || kind === "datetime" || kind === "time") {
    const time = sheetTime(display);
    if (time) return { display, kind: "number", number: time.number, style: { num_fmt: time.format }, typed: time.typed };
  }
  if ((kind === "int" || kind === "number") && fits(display)) return { display, kind: "number", number: Number(display), typed: display };
  return { display, kind: "text" };
}
