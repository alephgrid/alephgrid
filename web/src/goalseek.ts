// Goal seek: ask which number in one cell gives a formula the wanted result. The answer is
// shown first and written only when the person says so.
import type { Rpc } from "./api";
import { outcomeLine } from "./sheettools";
import { busy, dialogParts, el, formErrors, isBusy, openModal, withPick } from "./ui";

export interface SeekPlace { sheet: number; row: number; column: number }

/** `pick`: ask for one cell on the open sheet; `now`: what a cell holds as a number; `like`: a number written the way the cell shows its own. */
export interface SeekCells { read(text: string): SeekPlace | null; pick(label: string, now: string): Promise<string | null>; now(at: SeekPlace): number | null; like(at: SeekPlace, n: number): string; write(at: SeekPlace, value: number, from: SeekPlace): Promise<void> }

export function goalSeekDialog(rpc: Rpc, cell: string, { read, pick, now, like, write }: SeekCells): void {
  const input = (value: string, placeholder = "") => el("input", { type: "text", value, placeholder, autocomplete: "off", spellcheck: false });
  const set = input(cell), goal = input("", "1000"), by = input("", "B2");
  const says = outcomeLine(), error = el("div", { class: "dialog-error", role: "alert" });
  const find = el("button", { class: "btn btn-primary", type: "submit" }, "Find") as HTMLButtonElement;
  const use = el("button", { class: "btn btn-primary", type: "button", hidden: true }, "Change the cell") as HTMLButtonElement;
  const cancel = el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Cancel");
  let answer: { at: SeekPlace; value: number; from: SeekPlace } | null = null, asked = 0, free = () => {};
  const again = () => { asked++; answer = null; says.say(""); errors.clear(); use.hidden = true; find.hidden = false; free(); };
  for (const i of [set, goal, by]) i.addEventListener("input", again);
  use.addEventListener("click", async () => {
    if (!answer || isBusy(use)) return;
    const done = busy(use);
    try { await write(answer.at, answer.value, answer.from); modal.close(); } catch (e) { done(); errors.show(e); }
  });
  const field = (label: string, node: HTMLElement, hint?: string) => el("label", { class: "field" }, el("span", {}, label), node, hint ? el("small", {}, hint) : null);
  const form = el("form", { class: "dialog sheet-dialog", onsubmit: async (e: Event) => {
    e.preventDefault();
    if (answer) return;
    again();
    const at = read(set.value), change = read(by.value), wanted = Number(goal.value.replace(/[,\s]/g, ""));
    if (!at) { errors.show("Write one cell, as in B2 or Sheet1!B2.", set); return; }
    if (!goal.value.trim() || !Number.isFinite(wanted)) { errors.show("Write the wanted result as a number.", goal); return; }
    if (!change) { errors.show("Write one cell, as in B2 or Sheet1!B2.", by); return; }
    const mine = asked;
    free = busy(find); says.say("Looking…", "run");
    try {
      const r = await rpc.call("goal_seek", { cell: at, goal: wanted, by: change });
      if (mine !== asked) return;
      const from = now(change), name = by.value.trim().toUpperCase(), formula = set.value.trim().toUpperCase();
      const step = `${name} changes ${from === null ? "" : `from ${like(change, from)} `}to ${like(change, r.value)}.`;
      if (r.found) says.say(`${step} ${formula} becomes ${like(at, r.result)}.`, "good");
      else says.say(`${r.late ? `Time was up before an answer was found, and there may be one. To search on from another number, write it in ${name} first, and try again.` : "No answer was found."} With ${name} = ${like(change, r.value)}, ${formula} is ${like(at, r.result)}, not ${like(at, wanted)}.`, "bad");
      use.textContent = r.found ? `Change ${name}` : `Change ${name} anyway`;
      // Short of the result, changing the cell is the lesser choice.
      use.classList.toggle("btn-primary", r.found);
      answer = { at: change, value: r.value, from: at };
      free(); find.hidden = true; use.hidden = false; (r.found ? use : cancel).focus();
    } catch (x) { if (mine === asked) { says.say(""); free(); errors.show(x); } }
  } },
    ...dialogParts("Goal seek", [
    field("Set this formula", withPick(set, (v) => pick("Set this formula", v))), field("To this result", goal), field("By changing this cell", withPick(by, (v) => pick("By changing this cell", v)), "It holds a number that the formula reads."),
    says.node, error], [cancel, find, use], () => modal.close()));
  const errors = formErrors(form, error);
  const modal = openModal(form, () => modal.close());
  goal.focus();
}
