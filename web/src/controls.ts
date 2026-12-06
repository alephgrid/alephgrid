// Workbook controls of governed changes (docs/GOVERNED_SCALE_PLAN.md track B), in the
// Redline and Ledger style of review: tie-out checks every changeset must pass. Editors add,
// change and remove them; everyone with access sees them and what they say about the data now.

import { checksApi } from "./changesets";
import type { Check, CheckResult } from "./protocol";
import { confirmDialog, el, formDialog, panelDialog, refusal, toastError } from "./ui";

/** A pass or fail mark with its words (shape and text, not color alone). */
export function checkMark(r: CheckResult): HTMLElement {
  return el("span", { class: `check-mark ${r.ok ? "check-pass" : "check-fail"}` }, r.ok ? "✓ passes" : r.error ? "✗ could not run" : "✗ fails");
}

/** One check result as a ledger line: mark, name, and its message or error. */
export function checkLine(r: CheckResult): HTMLElement {
  return el("li", { class: "check-line" }, checkMark(r), el("span", { class: "check-name" }, r.name),
    r.error || r.message ? el("span", { class: "muted check-detail" }, r.error ?? r.message ?? "") : null);
}

async function editCheck(workbook: string, existing: Check | null): Promise<boolean> {
  const v = await formDialog(existing ? `Change check “${existing.name}”` : "Add a tie-out check", [
    { name: "name", label: "Name", value: existing?.name ?? "", placeholder: "e.g. Ledger balances" },
    { name: "sql", label: "Query", type: "textarea", mono: true, value: existing?.sql ?? "",
      placeholder: "SELECT sum(amount) = 0 AS ok, 'off by ' || sum(amount) AS message FROM ledger",
      hint: "Read-only SQL that returns a true or false column named ok, and optionally message. Every changeset runs it after its change; it cannot be approved while the check fails." },
    { name: "description", label: "What it guards (optional)", value: existing?.description ?? "" },
  ], existing ? "Save" : "Add check", (vals) => refusal(() => {
    const body = { name: vals.name.trim(), sql: vals.sql, description: vals.description.trim() };
    return existing ? checksApi.update(workbook, existing.id, body) : checksApi.add(workbook, body);
  }));
  return v !== null;
}

/** "Checks and locks…": the workbook's controls. `editor`: may change them. */
export function controlsDialog(workbook: string, editor: boolean): void {
  panelDialog("Checks and locks", async (body) => {
    const draw = async () => {
      const [checks, now] = await Promise.all([checksApi.list(workbook), checksApi.run(workbook).catch(() => [] as CheckResult[])]);
      const result = (c: Check) => now.find((r) => r.name === c.name);
      const rows = checks.map((c) => {
        const r = result(c);
        return el("li", { class: "control-row" },
          el("div", { class: "control-main" },
            r ? checkMark(r) : el("span", { class: "check-mark" }, "not run"),
            el("strong", {}, c.name),
            c.description ? el("span", { class: "muted" }, ` · ${c.description}`) : null,
            r && (r.message || r.error) ? el("p", { class: "muted check-detail" }, r.error ?? r.message ?? "") : null,
            el("details", { class: "rv-sql" }, el("summary", {}, "Query"), el("pre", { class: "mono" }, c.sql))),
          editor ? el("div", { class: "control-actions" },
            el("button", { class: "btn btn-small", type: "button", onclick: async () => { if (await editCheck(workbook, c)) await draw(); } }, "Change…"),
            el("button", { class: "btn btn-small", type: "button", onclick: async () => {
              if (await confirmDialog(`Remove check “${c.name}”?`, "Changesets stop running it from now on. The removal is recorded in the workbook's history.", "Remove", () => checksApi.remove(workbook, c.id))) await draw();
            } }, "Remove")) : null);
      });
      body.replaceChildren(
        el("section", { class: "settings-section", "aria-label": "Tie-out checks" },
          el("p", { class: "eyebrow" }, `Tie-out checks · ${checks.length}`),
          el("p", { class: "dialog-lede" }, "Queries that must hold after every change an agent proposes. A changeset runs them after its change, before anything is written: the reviewer sees the results, and it cannot be approved while one fails."),
          rows.length ? el("ul", { class: "control-list" }, ...rows) : el("p", { class: "muted" }, "No checks yet."),
          editor ? el("div", { class: "dialog-actions share-actions" },
            el("button", { class: "btn", type: "button", onclick: async () => { if (await editCheck(workbook, null)) await draw(); } }, "Add a check…")) : null));
    };
    try { await draw(); } catch (e) { toastError(e, body); }
  }, { lede: "What every governed change to this workbook must respect." });
}
