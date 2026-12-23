import { shortStamp } from "./format";
import type { Rpc } from "./api";
import type { HistoryEntry } from "./protocol";
import { undoneText } from "./undolog";
import { el, panelDialog, toast, toastError } from "./ui";

/** How many recent changes the dialog lists. */
const SHOWN = 200;

function describe(h: HistoryEntry): string {
  if (/^(step_)?(undo|redo)$/.test(h.op) && h.step) return `${h.op.endsWith("undo") ? "Undo" : "Redo"} of ${h.step.label}, change #${h.step.step}`;
  const what = h.op.replace(/_/g, " ");
  // Some operations are recorded in the server's own notation, which says nothing to a person.
  return /^[A-Z][A-Za-z]+( \{|$)/.test(h.summary) ? what : `${what}: ${h.summary}`;
}

/**
 * The workbook's recent changes, newest first. Each change is one step of the undo log,
 * whatever it touched: a step in force has Undo, an undone one Redo, on the entry that last
 * made or undid it. Both are refused, with the reason, when later work is in the way.
 */
export function historyDialog(rpc: Rpc, onUndone: () => void): void {
  panelDialog("Change history", async function render(body: HTMLElement): Promise<void> {
    const after = Math.max(0, rpc.revisions.last - SHOWN);
    const entries = (await rpc.call("history", { after, limit: SHOWN })).reverse();
    if (!entries.length) {
      body.replaceChildren(el("p", {}, "No changes yet."));
      return;
    }
    const note = (text: string, title = "") => el("span", { role: "cell", class: "muted", title }, text);
    const action = (h: HistoryEntry): HTMLElement => {
      const s = h.step;
      if (!s) return note("");
      if (s.blocked) return note("Cannot be undone", `Because ${s.blocked}`);
      if (!s.current) return note(s.done ? "" : "Undone");
      const redo = !s.done;
      return el("span", { role: "cell" }, el("button", {
        class: "btn btn-small", "aria-label": `${redo ? "Redo" : "Undo"} ${s.label}, change ${s.step}`,
        onclick: async () => {
          try {
            const out = await rpc.call(redo ? "step_redo" : "step_undo", { step: s.step });
            if (out) toast(undoneText(out.label, redo, out.agent), "success");
            onUndone();
            await render(body);
          } catch (e) {
            toastError(e, body);
          }
        },
      }, redo ? "Redo" : "Undo"));
    };
    body.replaceChildren(el("div", { class: "member-table history-table", role: "table", "aria-label": "Changes" }, ...entries.map((h) =>
      el("div", { class: "member-row", role: "row" },
        el("span", { role: "cell", class: "muted" }, `#${h.revision}`),
        el("span", { role: "cell" }, describe(h)),
        el("span", { role: "cell", class: "muted" }, `${h.actor ? `${h.actor}, ` : ""}${shortStamp(h.at_ms)}`),
        action(h)))));
  }, { lede: "Everyone's changes to this workbook. Undo takes a change back as a new change, unless later work is in the way." });
}
