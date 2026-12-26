// What the function panel (shell/functionspanel.ts), formula help and the cell editors share about
// workbook functions, and the suggestions under a cell being typed.

import type { Rpc } from "./api";
import { builtinFunctions } from "./catalog";
import type { FunctionDefinition, FunctionKind, TestValue, TestValueKind, WorkbookFunction } from "./protocol";
import { el } from "./ui";

/** Error values a test can pass or expect (the server's `TEST_ERRORS`). */
export const TEST_ERRORS = ["#N/A", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#NULL!", "#SPILL!", "#CALC!"];
export type ValueType = "entered" | "text" | "blank" | "error";

/** The version of a function its workbook uses. */
export const inUse = (f: WorkbookFunction): FunctionDefinition => f.versions.find((v) => v.version === f.pinned)!.definition;

/** The arguments with the types that are declared: `net: number`, `rate`. */
export const argumentsOf = (d: FunctionDefinition): string[] =>
  d.arguments.map((a, i) => { const t = d.argument_types?.[i]; return t && t !== "any" ? `${a}: ${t}` : a; });

/** A test value as text (typed values show their text). */
export function shown(v: TestValue): string {
  return typeof v === "string" ? v : v.type === "blank" ? "" : v.value;
}
export function typeOf(v: TestValue): ValueType {
  return typeof v === "string" ? "entered" : v.type;
}
/** How a result reads: its text, and its kind where the text alone could mislead. */
export function described(text: string, kind: TestValueKind | "entered"): string {
  if (kind === "error") return `${text} (error)`;
  if (kind === "text" && (text === "" || TEST_ERRORS.includes(text) || /^[-+]?\d/.test(text) || /^(TRUE|FALSE)$/i.test(text))) return text === "" ? "empty text" : `${text} (text)`;
  if (kind === "blank") return "blank";
  return text;
}
export function describeValue(v: TestValue): string {
  const type = typeOf(v);
  return type === "entered" ? shown(v) : described(shown(v), type);
}
/** The first test of the version in use, written as a call. */
export function exampleCall(f: WorkbookFunction, equals: boolean): string | undefined {
  const t = inUse(f).tests[0];
  if (!t) return undefined;
  const arg = (v: TestValue) => typeof v === "string" ? v : v.type === "blank" ? "" : v.type === "error" ? v.value : `"${v.value.replace(/"/g, '""')}"`;
  return `${equals ? "=" : ""}${f.name}(${t.arguments.map(arg).join(", ")}) → ${describeValue(t.expected)}`;
}

/** What a formula can name besides functions: the tables, and the one whose rows it is written for. */
export interface FormulaTables { /** Another sheet than the formula's is shown. */ elsewhere?(): boolean; all(): { name: string; columns: { name: string }[] }[]; own(): { name: string; columns: { name: string }[] } | null }
/** The text ends inside a `[` that is not closed. */
const inBracket = (text: string) => { let deep = 0; for (const c of text.replace(/"[^"]*"|'[[\]#@']/g, "")) deep = c === "[" ? deep + 1 : c === "]" ? Math.max(0, deep - 1) : deep; return deep > 0; };
/** Offered before the others that begin the same. */
const COMMON = ["SUM", "AVERAGE", "COUNT", "COUNTA", "IF", "MAX", "MIN", "ROUND", "SUMIF", "SUMIFS", "COUNTIF", "COUNTIFS", "AVERAGEIF", "IFERROR", "IFS", "XLOOKUP", "VLOOKUP", "INDEX", "MATCH", "AND", "OR", "NOT", "TODAY", "NOW", "DATE", "YEAR", "MONTH", "TEXT", "TRIM", "LEFT", "RIGHT", "MID", "LEN", "CONCAT", "TEXTJOIN", "FILTER", "SORT", "UNIQUE", "SUMPRODUCT", "SUBTOTAL"];
const rank = (name: string) => { const i = COMMON.indexOf(name); return i < 0 ? COMMON.length : i; };
interface Suggestion { insert: string; name: string; rest: string; says: string; example?: string }

let made = 0;
/** Suggest functions, tables and columns without changing the expression evaluator. */
export function functionCompletion(input: HTMLTextAreaElement, rpc: Rpc, engine: () => FunctionKind, tables: FormulaTables): () => void {
  let functions: WorkbookFunction[] = [];
  let disposed = false;
  let matches: Suggestion[] = [];
  let typed = 0, chosen = 0, moved = false;
  const help = el("div", { class: "function-completion", role: "region", "aria-label": "Function suggestions", hidden: true });
  const id = `suggestions-${++made}`;
  const options = el("div", { role: "listbox", id, "aria-label": "Suggestions" });
  // Read out: how many there are, and the one the arrows are on.
  const said = el("span", { class: "sr-only", role: "status" });
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-haspopup", "listbox");
  input.setAttribute("aria-expanded", "false");
  input.setAttribute("aria-controls", id);
  const hide = () => { help.hidden = true; reach(); };
  /** What the field says of its list. */
  const reach = () => {
    const open = !help.hidden && matches.length > 0;
    input.setAttribute("aria-expanded", String(open));
    if (open) input.setAttribute("aria-activedescendant", `${id}-${chosen}`); else input.removeAttribute("aria-activedescendant");
    const text = open ? `${matches[chosen].name}, ${chosen + 1} of ${matches.length} suggestions. Tab puts it in.` : "";
    if (said.textContent !== text) said.textContent = text;
  };

  const line = (s: Suggestion) => [el("span", { class: "function-signature" }, el("strong", {}, s.name), s.rest), s.says ? el("span", { class: "function-says" }, s.says) : null];
  const choose = (i: number) => {
    chosen = i;
    [...options.children].forEach((b, j) => { b.toggleAttribute("data-chosen", i === j); b.setAttribute("aria-selected", String(i === j)); if (i === j && moved) b.scrollIntoView({ block: "nearest" }); });
    reach();
  };
  const insert = (s: Suggestion) => {
    const end = input.selectionStart ?? input.value.length;
    // A bracket that is there already is not written twice.
    const more = s.insert.endsWith("]") && input.value[end] === "]" ? 1 : 0;
    input.setRangeText(s.insert, end - typed, end + more, "end");
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.focus();
  };
  /** Columns after `sales[`, or after `[` and `[@` where a formula is written for a table's rows. */
  const columns = (text: string): Suggestion[] | null => {
    // After `sales[[#This Row],[` too: what stands in the outer brackets before the column goes.
    const m = /(?:(?<![\p{L}\p{N}_.])([\p{L}_][\p{L}\p{N}_.]*))?\[(@?)((?:'.|[^'[\]])*)$/u.exec(text.replace(/\[@?(?:\[(?:'.|[^'[\]])*\]\s*[,:]\s*)*\[((?:'.|[^'[\]])*)$/u, "[$1"));
    if (!m) return null;
    const table = m[1] ? tables.all().find((t) => t.name.toLowerCase() === m[1].toLowerCase()) : tables.own();
    if (!table) return null;
    const part = m[3].toLowerCase();
    typed = m[3].length;
    return table.columns.filter((c) => c.name.toLowerCase().includes(part)).sort((a, b) => Number(b.name.toLowerCase().startsWith(part)) - Number(a.name.toLowerCase().startsWith(part)))
      .slice(0, 100).map((c) => ({ insert: `${c.name.replace(/['[\]#@]/g, "'$&")}]`, name: c.name, rest: "", says: "" }));
  };
  const update = (e?: Event) => {
    // Why the formula was refused is read first; the help comes back with the next change.
    if (e?.type !== "input" && input.getAttribute("aria-invalid") === "true") { matches = []; hide(); return; }
    const text = input.value.slice(0, input.selectionStart ?? input.value.length);
    moved = false;
    const cell = engine() === "formula";
    const named = text.startsWith("=") ? columns(text) : null;
    let current: Suggestion | undefined;
    if (named) matches = named;
    else {
      // Do not offer functions while entering ordinary text or quoted formula literals.
      let quote = "";
      for (let i = 0; i < text.length; i++) {
        const c = text[i];
        if (quote && c === quote && text[i + 1] === quote) { i++; continue; }
        if (quote && c === quote) quote = "";
        else if (!quote && (c === '"' || c === "'")) quote = c;
      }
      // Inside `[`, where no table is known, a name is a column's (or a file's) and never a function's.
      if ((cell && !text.startsWith("=")) || quote || (cell && inBracket(text))) { matches = []; hide(); return; }
      const word = text.match(/([\p{L}_][\p{L}\p{N}_.]*)$/u)?.[1] ?? "", prefix = word.toUpperCase();
      typed = word.length;
      // Cells call functions of every language; a SQL expression calls SQL and Python ones.
      const active = functions.filter((f) => cell || inUse(f).kind !== "formula").map((f): Suggestion => {
        const d = inUse(f), call = exampleCall(f, cell);
        return { insert: `${f.name}(`, name: f.name, rest: `(${argumentsOf(d).join(", ")})`, says: d.documentation ?? "", ...(call ? { example: `Example: ${call}` } : {}) };
      });
      if (cell) {
        const custom = new Set(active.map((f) => f.name));
        active.push(...builtinFunctions.filter((f) => !custom.has(f.name)).map((f) => ({ insert: `${f.name}(`, name: f.name, rest: f.signature!.slice(f.signature!.indexOf("(")), says: `${f.summary.replace(/\.$/, "")}.` }))
          .sort((a, b) => rank(a.name) - rank(b.name)));
      }
      const own = cell && prefix ? tables.all().filter((t) => /^[\p{L}_][\p{L}\p{N}_.]*$/u.test(t.name) && t.name.toUpperCase().startsWith(prefix)).map((t): Suggestion => ({ insert: `${t.name}[`, name: t.name, rest: "", says: "Table. Choose a column next." })) : [];
      matches = prefix ? [...active.filter((f) => f.name.startsWith(prefix)).slice(0, 8), ...own.slice(0, 4)] : [];
      const call = text.match(/([A-Za-z_][A-Za-z_0-9.]*)\([^()]*$/)?.[1]?.toUpperCase();
      current = active.find((f) => f.name === call);
    }
    options.replaceChildren(...matches.map((s, i) => el("button", { type: "button", role: "option", id: `${id}-${i}`, tabindex: "-1", class: "btn", onmousedown: (x: MouseEvent) => x.preventDefault(), onclick: () => insert(s) }, ...line(s), el("kbd", { "aria-hidden": "true" }, "Tab"))));
    options.hidden = !matches.length;
    help.replaceChildren(options);
    if (current) help.append(el("p", {}, ...line(current)), ...(current.example ? [el("p", { class: "function-example" }, current.example)] : []));
    if (matches.length) choose(0);
    help.hidden = !matches.length && !current;
    reach();
    // Argument help alone is not interactive: let clicks reach the grid for reference picking.
    help.classList.toggle("help-only", !matches.length);
    // In a cell the suggestions hang under it, inside the grid.
    if (input.classList.contains("grid-editor") && !help.hidden) {
      const room = input.closest<HTMLElement>("[role=grid]") ?? input.parentElement!, below = room.offsetTop + input.offsetTop + input.offsetHeight + 4;
      // On the cell's left edge, moved left only as far as the window needs.
      help.style.left = `${room.offsetLeft + Math.max(8, Math.min(input.offsetLeft, room.clientWidth - help.offsetWidth - 8))}px`;
      help.style.top = `${below + help.offsetHeight > room.offsetTop + room.clientHeight ? room.offsetTop + Math.max(8, input.offsetTop - help.offsetHeight - 4) : below}px`;
    }
  };
  const focus = async () => {
    // A grid may hold only rows: what is read out stands outside it.
    if (!help.isConnected) (input.closest("[role=grid]")?.parentElement ?? input.parentElement!).append(help, said);
    try { functions = await rpc.call("functions", {}); if (!disposed && document.activeElement === input) update(); }
    catch { /* The workbook already displays connection errors. */ }
  };
  const key = (e: KeyboardEvent) => {
    if (help.hidden || e.isComposing) return;
    const take = () => { e.preventDefault(); e.stopImmediatePropagation(); };
    if (matches.length && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") { take(); moved = true; choose((chosen + (e.key === "ArrowDown" ? 1 : matches.length - 1)) % matches.length); return; }
      // Enter saves the cell, unless a suggestion was gone to.
      if (e.key === "Tab" || (e.key === "Enter" && moved)) { take(); insert(matches[chosen]); return; }
    }
    // The help goes first, and then what is typed; both at once while another sheet is shown.
    if (e.key === "Escape") { if (matches.length || !tables.elsewhere?.()) take(); hide(); }
  };
  const blur = hide;
  input.addEventListener("focus", focus); input.addEventListener("input", update);
  input.addEventListener("click", update); input.addEventListener("keydown", key, true); input.addEventListener("blur", blur);
  return () => {
    disposed = true; help.remove(); said.remove(); input.removeEventListener("focus", focus);
    input.removeEventListener("input", update); input.removeEventListener("click", update);
    input.removeEventListener("keydown", key, true); input.removeEventListener("blur", blur);
  };
}
