// Insert and delete cells: the dialogs that ask which way the other cells go.
import type { CellShift } from "./protocol";
import { busy, dialogParts, el, isBusy, openModal } from "./ui";

export type ShiftChoice = CellShift | "rows" | "columns";

const CHOICES: Record<"insert" | "delete", [ShiftChoice, string][]> = {
  insert: [["right", "Shift cells right"], ["down", "Shift cells down"], ["rows", "Entire row"], ["columns", "Entire column"]],
  delete: [["left", "Shift cells left"], ["up", "Shift cells up"], ["rows", "Entire row"], ["columns", "Entire column"]],
};

/** Ask, then `run`: what it returns is why it could not be done, and the dialog stays. `not` says
 *  why a choice is not there. */
export function shiftDialog(what: "insert" | "delete", about: string, first: ShiftChoice, not: (c: ShiftChoice) => string | false, run: (c: ShiftChoice) => Promise<string | null>, done: () => void): void {
  const error = el("div", { class: "dialog-error", role: "alert" });
  const choices = CHOICES[what], start = !not(first) ? first : choices.find(([v]) => !not(v))?.[0];
  const inputs = choices.map(([value, label]) => {
    const why = not(value);
    const input = el("input", { type: "radio", name: "cell-shift", value, checked: value === start, disabled: !!why });
    return { input, row: el("label", { class: "calc-choice" }, input, el("span", {}, label, why ? el("small", {}, why) : null)) };
  });
  const ok = el("button", { class: `btn ${what === "delete" ? "btn-danger" : "btn-primary"}`, type: "submit", disabled: !start }, what === "insert" ? "Insert" : "Delete");
  const form = el("form", { class: "dialog sheet-dialog shift-dialog", onsubmit: async (e: Event) => {
    e.preventDefault();
    const picked = inputs.find((i) => i.input.checked)?.input.value as ShiftChoice | undefined;
    if (!picked || ok.disabled || isBusy(ok)) return;
    error.textContent = "";
    const free = busy(ok);
    const problem = await run(picked);
    free();
    if (problem === null) { modal.close(); done(); } else error.textContent = problem;
  } }, ...dialogParts(what === "insert" ? "Insert cells" : "Delete cells", [
    el("fieldset", { class: "calc-group", "aria-label": about }, ...inputs.map((i) => i.row)), error,
  ], [el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Cancel"), ok], () => modal.close()));
  // Another choice makes the reason old.
  form.addEventListener("change", () => { error.textContent = ""; });
  const modal = openModal(form, () => modal.close());
  (inputs.find((i) => i.input.checked)?.input ?? ok).focus();
}
