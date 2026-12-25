import type { SheetsExported } from "./protocol";
import type { CellValue, Kind } from "./types";

/** A person id as people read it; the local user of a server without sign-in is "the local user". */
export function personName(id: string): string {
  return id === "local" ? "the local user" : id.replace(/^user:/, "");
}

/** A day as people read it, the same way on every screen: "5 Jan 2027" (in the browser's locale). */
export function shortDay(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
}

/** A moment as people read it, the same way on every screen: "6 Dec 2026, 15:40". */
export function shortStamp(ms: number): string {
  return new Date(ms).toLocaleString(undefined, { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });
}

const grouped = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });

/** Excel "General"-style display: no thousands separators, at most ~10 significant digits. */
export function formatValue(v: CellValue, kind: Kind): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "boolean") return v ? "TRUE" : "FALSE";
  if (typeof v === "number") {
    if (kind === "int" || Number.isInteger(v)) return String(v);
    const abs = Math.abs(v);
    if (abs !== 0 && (abs >= 1e15 || abs < 1e-6)) return v.toExponential(4);
    return String(parseFloat(v.toPrecision(10)));
  }
  if (kind === "datetime") return v.replace("T", " ").replace(/\.\d+$/, "");
  return v;
}

/**
 * Summary numbers with digit grouping. Exact values arrive as strings (big integers,
 * decimals); they are grouped textually so no digit is lost to a double conversion.
 */
export function formatStat(v: CellValue | undefined): string {
  if (v === null || v === undefined || v === "" || (typeof v === "number" && Number.isNaN(v))) return "–";
  if (typeof v === "number") return grouped.format(v);
  if (typeof v === "boolean") return v ? "TRUE" : "FALSE";
  const m = /^(-?)(\d+)(\.\d+)?$/.exec(v);
  if (!m) return v;
  const sep = groupSeparator();
  return m[1] + m[2].replace(/\B(?=(\d{3})+(?!\d))/g, sep) + (m[3] ? decimalSeparator() + m[3].slice(1) : "");
}

/** The same for a short line of text: at most two decimals. */
export function shortStat(v: CellValue | undefined): string {
  const long = typeof v === "string" && /^-?\d+\.\d{3,}$/.test(v), n = Number(v);
  // Past 15 digits a double would change the whole part: drop the decimals from the text instead.
  if (!long) return formatStat(v);
  return Math.abs(n) < 1e13 ? grouped.format(n) : formatStat((v as string).replace(/(\.\d\d)\d+$/, "$1"));
}

function groupSeparator(): string {
  return new Intl.NumberFormat().formatToParts(1000).find((p) => p.type === "group")?.value ?? ",";
}

function decimalSeparator(): string {
  return new Intl.NumberFormat().formatToParts(1.5).find((p) => p.type === "decimal")?.value ?? ".";
}

export function isNumericKind(kind: Kind): boolean {
  return kind === "int" || kind === "number";
}

/** Raw text for editing / copying. */
export function rawText(v: CellValue): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "boolean") return v ? "true" : "false";
  return String(v);
}

/** Zero-based column index of letters such as `A` or `xfd`; the inverse of columnLetter. */
export const columnIndex = (letters: string) => [...letters.toUpperCase()].reduce((n, ch) => n * 26 + ch.charCodeAt(0) - 64, 0) - 1;

export function columnLetter(index: number): string {
  let s = "";
  let n = index + 1;
  while (n > 0) {
    const r = (n - 1) % 26;
    s = String.fromCharCode(65 + r) + s;
    n = Math.floor((n - 1) / 26);
  }
  return s;
}

/** "512 B", "1.5 KB", "20 MB": binary units, one decimal below 10. */
export function bytes(n: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n, i = 0;
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i++; }
  return `${v < 10 && i ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

const compact = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
/** "1.2M", "35K": a count in compact notation. */
export const formatCompact = (n: number): string => compact.format(n);

/** "1 row", "1,234 rows": a count with its noun; `many` for a plural that is not an added s. */
export const counted = (n: number, one: string, many = `${one}s`): string => `${formatCount(n)} ${n === 1 ? one : many}`;

/** What a file of all sheets holds: the rows of the tables, and which tables were cut. */
export function exportSays({ file_name, tables, rows_left_out }: SheetsExported): { text: string; cut: boolean } {
  if (!tables.length) return { text: `Exported ${file_name}`, cut: false };
  const said = `Exported ${counted(tables.reduce((n, t) => n + t.written, 0), "row")} of ${counted(tables.length, "table")} in ${file_name}.`;
  if (!rows_left_out) return { text: said, cut: false };
  const cut = tables.filter((t) => t.written < t.rows), more = cut.length - 3;
  const which = cut.slice(0, 3).map((t) => `${t.table} has its first ${formatCount(t.written)} of ${formatCount(t.rows)} rows`).join("; ");
  return { text: `${said} ${counted(rows_left_out, "row")} did not fit and ${rows_left_out === 1 ? "is" : "are"} not in the file: ${which}${more > 0 ? `; and ${counted(more, "more table")}` : ""}. CSV and Parquet exports hold every row.`, cut: true };
}

/** The name of a new sheet: "Sheet1", or the first number after it that is free ("Sheet 1" takes it too). */
export function newSheetName(taken: string[]): string {
  const have = new Set(taken.map((t) => t.toLowerCase().replace(/\s+/g, "")));
  let n = 1;
  while (have.has(`sheet${n}`)) n++;
  return `Sheet${n}`;
}

/** `name`, or with the first free number after it: "Untitled workbook 2". */
export function numberedName(name: string, taken: string[]): string {
  const have = new Set(taken.map((t) => t.trim().toLowerCase()));
  if (!have.has(name.toLowerCase())) return name;
  let n = 2;
  while (have.has(`${name} ${n}`.toLowerCase())) n++;
  return `${name} ${n}`;
}

export function formatCount(n: number): string {
  return n.toLocaleString();
}
