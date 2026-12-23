// Goal seek: ask which number in one cell gives a formula the wanted result. The answer is
// shown first and written only when the person says so.
import type { Rpc } from "./api";
import { dialogParts, el, openModal } from "./ui";

export interface SeekPlace { sheet: number; row: number; column: number }

/** `now`: what a cell holds as a number; `like`: a number written the way the cell shows its own. */
export interface SeekCells { read(text: string): SeekPlace | null; now(at: SeekPlace): number | null; like(at: SeekPlace, n: number): string; write(at: SeekPlace, value: number): Promise<void> }

export function goalSeekDialog(rpc: Rpc, cell: string, { read, now, like, write }: SeekCells): void {
  const input = (value: string, placeholder = "") => el("input", { type: "text", value, placeholder, autocomplete: "off", spellcheck: false });
  const set = input(cell), goal = input("", "1000"), by = input("", "B2");
  const says = el("p", { class: "dialog-note", role: "status" }), error = el("div", { class: "dialog-error", role: "alert" });
  const find = el("button", { class: "btn btn-primary", type: "submit" }, "Find") as HTMLButtonElement;
  const use = el("button", { class: "btn btn-primary", type: "button", hidden: true }, "Change the cell") as HTMLButtonElement;
  const cancel = el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Cancel");
  let answer: { at: SeekPlace; value: number } | null = null, asked = 0;
  const again = () => { asked++; answer = null; says.textContent = ""; error.textContent = ""; use.hidden = true; find.hidden = false; find.disabled = false; };
  for (const i of [set, goal, by]) i.addEventListener("input", again);
  use.addEventListener("click", async () => {
    if (!answer) return;
    use.disabled = true;
    try { await write(answer.at, answer.value); modal.close(); } catch (e) { error.textContent = (e as Error).message; use.disabled = false; }
  });
  const field = (label: string, node: HTMLElement, hint?: string) => el("label", { class: "field" }, el("span", {}, label), node, hint ? el("small", {}, hint) : null);
  const form = el("form", { class: "dialog sheet-dialog", onsubmit: async (e: Event) => {
    e.preventDefault();
    if (answer) return;
    again();
    const at = read(set.value), change = read(by.value), wanted = Number(goal.value.replace(/[,\s]/g, ""));
    if (!at || !change) { error.textContent = "Write one cell in each field, as in B2 or Sheet1!B2"; return; }
    if (!goal.value.trim() || !Number.isFinite(wanted)) { error.textContent = "Write the wanted result as a number"; return; }
    const mine = asked;
    find.disabled = true; says.textContent = "Looking…";
    try {
      const r = await rpc.call("goal_seek", { cell: at, goal: wanted, by: change });
      if (mine !== asked) return;
      const from = now(change), name = by.value.trim().toUpperCase(), formula = set.value.trim().toUpperCase();
      const step = `${name} changes ${from === null ? "" : `from ${like(change, from)} `}to ${like(change, r.value)}.`;
      says.textContent = r.found ? `${step} ${formula} becomes ${like(at, r.result)}.`
        : `No answer was found. With ${name} = ${like(change, r.value)}, ${formula} is ${like(at, r.result)}, not ${like(at, wanted)}.`;
      use.textContent = r.found ? `Change ${name}` : `Change ${name} anyway`;
      // Short of the result, changing the cell is the lesser choice.
      use.classList.toggle("btn-primary", r.found);
      answer = { at: change, value: r.value };
      find.hidden = true; use.hidden = false; use.disabled = false; (r.found ? use : cancel).focus();
    } catch (x) { if (mine === asked) { says.textContent = ""; error.textContent = (x as Error).message; find.disabled = false; } }
  } },
    ...dialogParts("Goal seek", [
    field("Set this formula", set), field("To this result", goal), field("By changing this cell", by, "It holds a number that the formula reads."),
    says, error], [cancel, find, use], () => modal.close()));
  const modal = openModal(form, () => modal.close());
  goal.focus();
}
