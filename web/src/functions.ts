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

/** Suggest active workbook functions without changing the expression evaluator. */
export function functionCompletion(input: HTMLInputElement, rpc: Rpc, engine: () => FunctionKind): () => void {
  let functions: WorkbookFunction[] = [];
  let disposed = false;
  let matches: { name: string; help: string; example?: string }[] = [];
  const help = el("div", { class: "function-completion", role: "region", "aria-label": "Function suggestions", hidden: true });

  const signature = (f: WorkbookFunction) => {
    const d = inUse(f);
    return `${f.name}(${argumentsOf(d).join(", ")})${d.documentation ? ` — ${d.documentation}` : ""}`;
  };
  const exampleOf = (f: WorkbookFunction): string | undefined => {
    const call = exampleCall(f, engine() === "formula");
    return call && `Example: ${call}`;
  };
  /** "NAME(arguments) — what it does", the second part quieter. */
  const line = (s: string) => {
    const at = s.indexOf(" — ");
    return at < 0 ? [s] : [el("span", { class: "function-signature" }, s.slice(0, at)), el("span", { class: "muted" }, s.slice(at))];
  };
  const update = () => {
    const text = input.value.slice(0, input.selectionStart ?? input.value.length);
    // Do not offer functions while entering ordinary text or quoted formula literals.
    let quote = "";
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (quote && c === quote && text[i + 1] === quote) { i++; continue; }
      if (quote && c === quote) quote = "";
      else if (!quote && (c === '"' || c === "'")) quote = c;
    }
    if ((engine() === "formula" && !text.startsWith("=")) || quote) { matches = []; help.hidden = true; return; }
    const prefix = text.match(/([A-Za-z_][A-Za-z_0-9.]*)$/)?.[1]?.toUpperCase();
    // Cells call functions of every language; a SQL expression calls SQL and Python ones.
    const active = functions.filter(f => engine() === "formula" || inUse(f).kind !== "formula")
      .map((f): { name: string; help: string; example?: string } => ({ name: f.name, help: signature(f), example: exampleOf(f) }));
    if (engine() === "formula") {
      const custom = new Set(active.map(f => f.name));
      active.push(...builtinFunctions.filter(f => !custom.has(f.name)).map(f => ({ name: f.name, help: `${f.signature} — ${f.summary}` })));
    }
    matches = prefix ? active.filter(f => f.name.startsWith(prefix)).slice(0, 8) : [];
    const call = text.match(/([A-Za-z_][A-Za-z_0-9]*)\([^()]*$/)?.[1]?.toUpperCase();
    const current = active.find(f => f.name === call);
    const insert = (f: { name: string }) => {
      const end = input.selectionStart ?? input.value.length;
      input.setRangeText(`${f.name}(`, end - (prefix?.length ?? 0), end, "end");
      update(); input.focus();
    };
    help.replaceChildren(...matches.map(f => el("button", { type: "button", class: "btn", onmousedown: (e: MouseEvent) => e.preventDefault(), onclick: () => insert(f) }, ...line(f.help))));
    if (current) help.append(el("p", {}, ...line(current.help)), ...(current.example ? [el("p", { class: "function-example" }, current.example)] : []));
    help.hidden = !matches.length && !current;
    // Argument help alone is not interactive: let clicks reach the grid for reference picking.
    help.classList.toggle("help-only", !matches.length);
    // In a cell the suggestions hang under it, inside the grid.
    if (input.classList.contains("grid-editor") && !help.hidden) {
      const room = input.parentElement!, below = input.offsetTop + input.offsetHeight + 4;
      // On the cell's left edge, or on its right one when there is no room.
      const left = input.offsetLeft + help.offsetWidth + 8 <= room.clientWidth ? input.offsetLeft : input.offsetLeft + input.offsetWidth - help.offsetWidth;
      help.style.left = `${Math.max(8, left)}px`;
      help.style.top = `${below + help.offsetHeight > room.clientHeight ? Math.max(8, input.offsetTop - help.offsetHeight - 4) : below}px`;
    }
  };
  const focus = async () => {
    if (!help.isConnected) input.parentElement!.append(help);
    try { functions = await rpc.call("functions", {}); if (!disposed && document.activeElement === input) update(); }
    catch { /* The workbook already displays connection errors. */ }
  };
  const key = (e: KeyboardEvent) => {
    if (e.key === "Tab" && matches.length && !e.shiftKey && !help.hidden) {
      e.preventDefault(); e.stopImmediatePropagation(); help.querySelector<HTMLButtonElement>("button")!.click();
    } else if (e.key === "Escape" && !help.hidden) {
      e.preventDefault(); e.stopImmediatePropagation(); help.hidden = true;
    }
  };
  const blur = () => { help.hidden = true; };
  input.addEventListener("focus", focus); input.addEventListener("input", update);
  input.addEventListener("click", update); input.addEventListener("keydown", key, true); input.addEventListener("blur", blur);
  return () => {
    disposed = true; help.remove(); input.removeEventListener("focus", focus);
    input.removeEventListener("input", update); input.removeEventListener("click", update);
    input.removeEventListener("keydown", key, true); input.removeEventListener("blur", blur);
  };
}
