// A Table's values on the clipboard (#226). A Table sends its dates, times and decimals as text; a
// sheet holds them as numbers. Here each becomes the number it is, by the kind of its column, and
// text stays text. What a Table takes back is the exact text.

import { rawText } from "./format";
import type { OutCell } from "./clipboardout";
import type { CellValue, Kind, PastedCell, PasteMode } from "./protocol";

/** A copied cell for a paste in this browser. `exact`: the text of a Table's date, time or decimal, as
 *  the Table has it. `value` is then the same text, or its number where a sheet cannot read the text. */
export type ClipCell = PastedCell & { exact?: string };

/** A date or a time of the database as a sheet holds it: its number, with parts of a second, and its format. */
export interface SheetTime { number: number; format: string; /** Typed in a sheet, the text gives this number. */ typed: boolean }

const DAY = 86_400;
/** `2027-01-04`, `09:15:42`, or both, with parts of a second; a zone only when it is UTC. */
const TIME = /^(?:(\d{4})-(\d\d)-(\d\d))?(?:(^| )(\d\d):(\d\d):(\d\d)(\.\d+)?(?:\+00(?::00)?)?)?$/;

/** `text` as a date or time of a sheet. Undefined for other text, and for what a sheet has no number
 *  for: days before 31 December 1899 or after 9999, `24:00:00`, more parts of a second than fit. */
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
  if (h === undefined) return { number: day, format: "yyyy-mm-dd", typed: true };
  if (+h > 23 || +mi > 59 || +s > 59) return undefined;
  const seconds = +h * 3600 + +mi * 60 + +s + Number(part ?? 0), number = day + seconds / DAY;
  if (Math.abs((number - day) * DAY - seconds) >= 0.5 / 10 ** Math.max(0, (part?.length ?? 0) - 1)) return undefined;
  return { number, format: y ? "yyyy-mm-dd hh:mm:ss" : "hh:mm:ss", typed: !part && !text.includes("+") };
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
    if (time) return { display, kind: "number", number: time.number, style: { num_fmt: time.format }, from: kind };
  }
  if ((kind === "int" || kind === "number") && fits(display)) return { display, kind: "number", number: Number(display), from: kind };
  return { display, kind: "text" };
}

/** The clipboard cell of a value that came `from` a Table's column, for a paste. */
export function tableClip(c: OutCell): ClipCell {
  const time = c.style?.num_fmt ? sheetTime(c.display) : undefined;
  return { value: time && !time.typed ? String(time.number) : c.display, ...(c.style ? { style: c.style } : {}), exact: c.display };
}

/** What a sheet gets of a copied cell. Values alone bring no format, and may go into a cell for text: a
 *  value that a sheet cannot read from its text stays that text there. */
export function sheetCell({ exact, ...cell }: ClipCell, mode: PasteMode): PastedCell {
  return exact === undefined || exact === cell.value || mode === "all" || mode === "formats" ? cell : { value: exact, text: true };
}
