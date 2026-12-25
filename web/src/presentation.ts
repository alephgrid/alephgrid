import { Rpc } from "./api";
import { busy, dialogParts, el, FieldError, formErrors, isBusy, openModal } from "./ui";
import { kindIcon } from "./icons";
import { formatValue } from "./format";
import type { CellValue, Column, Presentation, DisplayFormat, DisplayKind, ColorRule } from "./protocol";
import { selectBox } from "./shell/dropdown";
export const emptyPresentation = (): Presentation => ({ hidden: [], frozen: 0, formats: {}, rules: [] });
const numberFormats = new Map<string, Intl.NumberFormat>();
const dateFormats = new Map<string, Intl.DateTimeFormat>();
function numberFormat(locale: string) { let f = numberFormats.get(locale); if (!f) { f = new Intl.NumberFormat(locale); numberFormats.set(locale, f); } return f; }
/** The number format codes of the toolbar as a column's display format: null for General,
 *  undefined when a Table's column has no such format. */
export function formatFromCode(code: string, like?: DisplayFormat): DisplayFormat | null | undefined {
  if (code === "" || code.toLowerCase() === "general") return null;
  const base = { locale: like?.locale ?? "en-US", timezone: like?.timezone ?? "UTC", decimals: 0 };
  if (/^y+[-/]m+[-/]d+( h+:m+(:s+)?)?$/i.test(code)) return { ...base, kind: /h/i.test(code) ? "datetime" : "date" };
  // A currency: `$#,##0.00`, `€#,##0.00` or, as spreadsheets write it, `[$€-407]#,##0.00`.
  const money = /^(?:\[\$([^\]\-\d]{1,5})(?:-[^\]]*)?\]|([$€£¥₹])) ?(?:#,##)?0(?:\.(0+))?$/.exec(code);
  if (money) return { ...base, kind: "currency", symbol: money[1] ?? money[2], decimals: Math.min(12, money[3]?.length ?? 0) };
  const m = /^(?:#,##)?0(?:\.(0+))?(%?)$/.exec(code);
  return m ? { ...base, kind: m[2] ? "percent" : "number", decimals: m[1]?.length ?? 0, ...(!m[2] && !code.startsWith("#") ? { plain: true } : {}) } : undefined;
}
/** The inverse of [`formatFromCode`], to show a column's format on the toolbar. */
export function codeOfFormat(f: DisplayFormat | undefined): string {
  if (!f || f.kind === "general") return "";
  if (f.kind === "date") return "yyyy-mm-dd";
  if (f.kind === "datetime") return "yyyy-mm-dd hh:mm";
  const decimals = f.decimals ? `.${"0".repeat(f.decimals)}` : "";
  if (f.kind === "currency") return `${(f.symbol ?? "$") === "$" ? "$" : `[$${f.symbol}]`}#,##0${decimals}`;
  return f.kind === "percent" ? `0${decimals}%` : `${f.plain ? "" : "#,##"}0${decimals}`;
}
/** Decimal strings never pass through Number; formatting rounds using integer arithmetic. */
export function displayValue(value: CellValue, column: Column, f?: DisplayFormat): string {
  if (!f || f.kind === "general" || value === null) return formatValue(value, column.kind);
  if (f.kind === "currency") {
    if (value === "" || !Number.isFinite(Number(value))) return formatValue(value, column.kind);
    const shown = displayValue(value, column, { ...f, kind: "number", plain: false }), symbol = f.symbol ?? "$";
    // The sign before the symbol; a space after letters, as in CHF 12.00.
    const mark = /\p{L}$/u.test(symbol) ? `${symbol} ` : symbol, sign = /^[-−]/.exec(shown)?.[0] ?? "";
    return `${sign}${mark}${shown.slice(sign.length)}`;
  }
  if (f.kind === "number" || f.kind === "percent") {
    if (typeof value === "number" && Number.isFinite(value)) {
      const key = `${f.locale}:${f.kind}:${f.decimals}:${f.plain ?? false}`;
      let nf = numberFormats.get(key);
      if (!nf) { nf = new Intl.NumberFormat(f.locale, { style: f.kind === "percent" ? "percent" : "decimal", minimumFractionDigits: f.decimals, maximumFractionDigits: f.decimals, useGrouping: !f.plain }); numberFormats.set(key, nf); }
      return nf.format(value);
    }
    const text = String(value), m = /^(-?)(\d+)(?:\.(\d*))?$/.exec(text);
    if (!m) return formatValue(value, column.kind);
    const decimals = Math.min(f.decimals, 12), fraction = m[3] ?? "";
    let n = BigInt(m[2] + fraction), scale = fraction.length - (f.kind === "percent" ? 2 : 0);
    if (scale > decimals) { const divisor = 10n ** BigInt(scale - decimals); n = (n + divisor / 2n) / divisor; }
    else n *= 10n ** BigInt(decimals - scale);
    const divisor = 10n ** BigInt(decimals), whole = n / divisor;
    const nf = numberFormat(f.locale), separator = nf.formatToParts(1.1).find(p => p.type === "decimal")?.value ?? ".";
    return `${m[1] && n !== 0n ? "-" : ""}${f.plain ? whole : nf.format(whole)}${decimals ? separator + (n % divisor).toString().padStart(decimals, "0") : ""}${f.kind === "percent" ? "%" : ""}`;
  }
  const text = String(value);
  // DATE has no timezone. Naive TIMESTAMP values are interpreted as UTC explicitly.
  const dateOnly = column.kind === "date";
  const iso = dateOnly ? `${text.slice(0, 10)}T00:00:00Z` : text.replace(" ", "T").replace(/([+-]\d{2})$/, "$1:00");
  const date = new Date(dateOnly || /(?:Z|[+-]\d{2}:?\d{2})$/.test(iso) ? iso : iso + "Z");
  if (!Number.isFinite(date.getTime())) return formatValue(value, column.kind);
  const timezone = dateOnly ? "UTC" : f.timezone, key = `${f.locale}:${timezone}:${f.kind}`;
  let df = dateFormats.get(key);
  if (!df) { df = new Intl.DateTimeFormat(f.locale, { timeZone: timezone, year: "numeric", month: "2-digit", day: "2-digit", ...(f.kind === "datetime" && !dateOnly ? { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false } as const : {}) }); dateFormats.set(key, df); }
  return df.format(date);
}
export function cellColor(value: CellValue, column: string, rules: ColorRule[]): string | undefined {
  const colors: Record<string, string> = { red: "#d33b3b33", green: "#209a5833", amber: "#c4841233" };
  for (const rule of rules.slice(0, 16)) {
    if (rule.column !== column) continue;
    const n = Number(value);
    // Avoid making rounded comparisons of integers outside the safe range.
    const numeric = value !== null && value !== "" && Number.isFinite(n) && Math.abs(n) <= Number.MAX_SAFE_INTEGER;
    const match = rule.condition === "empty" ? value === null || value === "" : numeric && (rule.condition === "greater" ? n > rule.value : rule.condition === "less" ? n < rule.value : n === rule.value);
    if (match) return colors[rule.color];
  }
}
const KIND_NAMES: Record<DisplayKind, string> = { general: "General", number: "Number", percent: "Percent", currency: "Currency", date: "Date", datetime: "Date and time" };
const LANGUAGES: [string, string][] = [["en-US", "English (United States)"], ["en-GB", "English (United Kingdom)"], ["de-DE", "German (Germany)"], ["fr-FR", "French (France)"], ["hi-IN", "Hindi (India)"], ["ja-JP", "Japanese (Japan)"]];
const ZONES: [string, string][] = [["UTC", "UTC"], ["Asia/Kolkata", "Kolkata"], ["America/New_York", "New York"], ["Europe/London", "London"], ["Asia/Tokyo", "Tokyo"]];

/** Column formats: which columns of a table show, and how their values read. */
export async function presentationDialog(rpc: Rpc, table: string, changed: () => Promise<void>): Promise<() => void> {
  const columns = (await rpc.call("schema", {})).find(t => t.name === table)?.columns ?? [];
  const p = await rpc.call("presentation", { table });
  const field = (label: string, input: HTMLElement) => el("label", { class: "field" }, el("span", {}, label), input);
  // A choice made elsewhere, that is not in the list, stays one of the choices.
  const choice = (label: string, values: [string, string][], selected: string) => {
    const e = selectBox({ "aria-label": label }, ...[...values, ...(values.some(([v]) => v === selected) ? [] : [[selected, selected] as [string, string]])].map(([v, text]) => el("option", { value: v }, text)));
    e.value = selected;
    return e;
  };
  const first = Object.values(p.formats)[0];
  const locale = choice("Language and region", LANGUAGES, first?.locale ?? "en-US");
  const timezone = choice("Time zone", ZONES, first?.timezone ?? "UTC");
  const decimals = el("input", { type: "number", min: 0, max: 12, value: first?.decimals ?? 2, "aria-label": "Decimal places" });
  const symbol = el("input", { value: Object.values(p.formats).find(f => f.symbol)?.symbol ?? "$", maxlength: 5, "aria-label": "Currency symbol" });
  const rows = columns.map(c => {
    const show = el("input", { type: "checkbox", checked: !p.hidden.includes(c.name), "aria-label": `Show ${c.name}` });
    const kinds: DisplayKind[] = ["general", ...(["int", "number"].includes(c.kind) ? ["number", "percent", "currency"] as const : []), ...(["date", "datetime"].includes(c.kind) ? ["date", "datetime"] as const : [])];
    const format = choice(`Format ${c.name}`, kinds.map((k) => [k, KIND_NAMES[k]]), p.formats[c.name]?.kind ?? "general");
    return { c, show, format, row: el("tr", {}, el("th", { scope: "row" }, el("span", { class: "format-column" }, kindIcon(c.kind, 14), el("span", {}, c.name))), el("td", {}, show), el("td", {}, format)) };
  });
  // Marks from before conditional formatting had its own panel: they can be taken off here.
  const rules = [...p.rules], ruleList = el("div", { class: "format-marks" }), error = el("p", { class: "dialog-error", role: "alert" });
  const renderRules = () => ruleList.replaceChildren(...(rules.length ? [el("p", {}, "Older colors, from before Conditional formatting:")] : []), ...rules.map((r, i) => el("div", {}, el("span", {}, `${r.column}: ${r.condition === "empty" ? "empty" : `${{ greater: "greater than", less: "less than", equal: "equal to" }[r.condition]} ${r.value}`}, ${r.color === "amber" ? "yellow" : r.color}`),
    el("button", { class: "btn", type: "button", onclick: () => { rules.splice(i, 1); renderRules(); }, "aria-label": `Remove rule ${i + 1}` }, "Remove"))));
  renderRules();
  const save = el("button", { class: "btn btn-primary", type: "submit" }, "Save");
  const submit = async () => {
    if (isBusy(save)) return;
    error.textContent = "";
    if (rows.length && rows.every((r) => !r.show.checked)) { error.textContent = "Show at least one column."; return; }
    const places = Number(decimals.value);
    if (decimals.value.trim() === "" || !Number.isInteger(places) || places < 0 || places > 12) { errors.show(new FieldError(decimals, "Enter a whole number from 0 to 12.")); return; }
    const free = busy(save);
    try {
      const formats: Record<string, DisplayFormat> = {};
      for (const r of rows) if (r.format.value !== "general") formats[r.c.name] = { kind: r.format.value as DisplayKind, decimals: places, locale: locale.value, timezone: timezone.value, ...(r.format.value === "number" && p.formats[r.c.name]?.plain ? { plain: true } : {}), ...(r.format.value === "currency" ? { symbol: symbol.value.trim() || "$" } : {}) };
      await rpc.call("save_presentation", { table, presentation: { ...p, hidden: rows.filter(r => !r.show.checked).map(r => r.c.name), formats, rules } });
      await changed(); modal.close();
    } catch (e) { errors.show(e); } finally { free(); }
  };
  const form = el("form", { class: "dialog sheet-dialog wide formats-dialog", novalidate: true, onsubmit: (e: Event) => { e.preventDefault(); void submit(); } }, ...dialogParts("Column formats", [
    el("p", { class: "dialog-lede" }, "Changes how the values look, not the values. Hidden columns are left out of exports too."),
    el("div", { class: "formats-scroll" }, el("table", { class: "formats-table" }, el("thead", {}, el("tr", {}, ...["Column", "Show", "Format"].map((h) => el("th", { scope: "col" }, h)))), el("tbody", {}, ...rows.map((r) => r.row)))),
    el("div", { class: "formats-all" }, field("Language and region", locale), field("Time zone", timezone), field("Decimal places", decimals), field("Currency symbol", symbol)),
    ruleList, error],
    [el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Cancel"), save], () => modal.close()));
  const errors = formErrors(form, error);
  const modal = openModal(form, () => modal.close()); (rows[0]?.format ?? locale).focus(); return () => modal.close();
}
