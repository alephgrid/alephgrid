// The formula bar: the name box (where the selection is; click it to go somewhere else), the
// fx mark and the input.

import { isMac } from "../commands";
import { icon } from "../icons";
import { store, stored, unstore } from "../storage";
import { el, toast } from "../ui";

interface NameBoxHost {
  /** The text to start editing from. */
  text: () => string;
  /** Go there: null when done, or why not. */
  go: (text: string) => Promise<string | null>;
  /** Focus returns to the grid when editing ends without a move. */
  done: () => void;
}

/** `ref` shows the active cell; pressing it puts an input in its place until Enter or Escape. */
export function nameBox(ref: HTMLButtonElement, host: NameBoxHost): HTMLElement {
  const input = el("input", { class: "name-input", "aria-label": "Go to a cell, range or name", spellcheck: false, autocomplete: "off", hidden: true });
  const box = el("div", { class: "name-box" }, ref, input);
  const stop = () => { input.hidden = true; ref.hidden = false; };
  ref.addEventListener("click", () => {
    if (!ref.textContent) return;
    input.value = host.text();
    input.removeAttribute("aria-invalid");
    ref.hidden = true;
    input.hidden = false;
    input.focus();
    input.select();
  });
  input.addEventListener("input", () => input.removeAttribute("aria-invalid"));
  input.addEventListener("blur", stop);
  input.addEventListener("keydown", async (e) => {
    if (e.isComposing) return;
    e.stopPropagation();
    if (e.key === "Escape") { e.preventDefault(); stop(); host.done(); return; }
    if (e.key !== "Enter") return;
    e.preventDefault();
    const text = input.value.trim();
    if (!text) { stop(); host.done(); return; }
    const problem = await host.go(text);
    if (problem === null) { stop(); return; }
    input.setAttribute("aria-invalid", "true");
    toast(problem, "error");
  });
  return box;
}

/** The bar shows one line; the button at its end, or Ctrl+Shift+U, opens it for long formulas and
 *  text of several lines. How it was left is kept in this browser. */
export type FormulaBar = HTMLElement & { toggle(): void };
const OPEN_KEY = "alephgrid-formula-bar";

export function formulaBar(name: HTMLElement, input: HTMLElement, legend: HTMLElement, insert: () => void, ...end: HTMLElement[]): FormulaBar {
  const button = el("button", { class: "icon-btn formula-open", type: "button", onclick: () => bar.toggle() }, icon("chevron", 12));
  const node = el("div", { class: "formula-bar" }, name,
    el("button", { class: "fx", type: "button", title: "Function help: find a function and insert it", "aria-label": "Function help",
      // What is typed in the bar goes on: the function is put into it.
      onmousedown: (e: MouseEvent) => e.preventDefault(), onclick: insert }, icon("fx")),
    el("div", { class: "formula-field" }, input, legend), ...end, button);
  const show = (open: boolean) => {
    node.classList.toggle("open", open);
    button.setAttribute("aria-expanded", String(open));
    button.title = `${open ? "Show one line" : "Show more lines"} (${isMac() ? "⇧⌘U" : "Ctrl+Shift+U"})`;
    button.setAttribute("aria-label", open ? "Show one line of the formula bar" : "Show more lines of the formula bar");
  };
  const bar = Object.assign(node, { toggle: () => {
    const open = !node.classList.contains("open");
    show(open);
    if (open) store(OPEN_KEY, "open"); else unstore(OPEN_KEY);
  } });
  show(stored(OPEN_KEY) === "open");
  return bar;
}
