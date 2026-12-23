// The formula bar: the name box (where the selection is; click it to go somewhere else), the
// fx mark and the input.

import { icon } from "../icons";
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

export function formulaBar(name: HTMLElement, input: HTMLElement, legend: HTMLElement, ...end: HTMLElement[]): HTMLElement {
  return el("div", { class: "formula-bar" }, name,
    el("span", { class: "fx", "aria-hidden": "true" }, icon("fx")),
    el("div", { class: "formula-field" }, input, legend), ...end);
}
