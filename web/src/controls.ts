// Workbook controls of governed changes (docs/GOVERNED_SCALE_PLAN.md track B), in the
// Redline and Ledger style of review: tie-out checks every changeset must pass, and period
// locks no change may touch. Editors add, change and remove checks; people who decide on
// changes lock and unlock periods (each with a receipt and a proof anyone can verify).
// Everyone with access sees them.

import { withStepUp } from "./agents";
import { checksApi, locksApi } from "./changesets";
import type { Check, CheckResult, PeriodLock } from "./protocol";
import { personName, shortDay } from "./format";
import { icon } from "./icons";
import { confirmDialog, el, formDialog, panelDialog, refusal, toast, toastError } from "./ui";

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

async function addLock(workbook: string, tables: string[]): Promise<boolean> {
  const v = await formDialog("Lock a period", [
    tables.length ? { name: "table", label: "Table", type: "select", options: tables.map((t) => ({ value: t, label: t })) } : { name: "table", label: "Table" },
    { name: "date_column", label: "Date column", placeholder: "e.g. posted_on", hint: "A date or timestamp column (or text written as YYYY-MM-DD)." },
    { name: "through", label: "Locked through", type: "date", hint: "Rows dated on or before this day cannot be changed, by people or agents, until the lock is removed." },
    { name: "note", label: "Why (optional)", placeholder: "e.g. September is closed" },
  ], "Lock", (vals) => refusal(async () => {
    const lock = await withStepUp(() => locksApi.add(workbook, { table: vals.table, date_column: vals.date_column.trim(), through: vals.through, note: vals.note.trim() }));
    toast(`Locked ${lock.rows.toLocaleString()} row${lock.rows === 1 ? "" : "s"} of ${lock.table}${lock.receipt ? `; receipt #${lock.receipt.seq}` : ""}`, "success");
  }));
  return v !== null;
}

function lockRow(workbook: string, l: PeriodLock, decider: boolean, redraw: () => Promise<void>): HTMLElement {
  const verdict = el("span", { class: "check-mark" }, "");
  return el("li", { class: "control-row" },
    el("div", { class: "control-main" },
      el("span", { class: "lock-glyph", "aria-hidden": "true" }, icon("lock", 14)),
      el("strong", { class: "mono" }, l.table),
      el("span", {}, `rows with ${l.date_column} on or before ${l.through}`),
      verdict,
      l.note ? el("p", { class: "muted check-detail" }, l.note) : null,
      el("p", { class: "muted check-detail mono", title: l.digest }, `${l.rows.toLocaleString()} rows · locked ${shortDay(l.created_at)} by ${personName(l.author)} · proof ${l.digest.slice(0, 12)}…`)),
    el("div", { class: "control-actions" },
      el("button", { class: "btn btn-small", type: "button", onclick: async () => {
        try {
          const v = await locksApi.verify(workbook, l.id);
          verdict.className = `check-mark ${v.intact ? "check-pass" : "check-fail"}`;
          verdict.textContent = v.intact ? "✓ intact" : `✗ changed (${v.rows_now.toLocaleString()} rows now)`;
        } catch (e) { toastError(e); }
      } }, "Verify"),
      decider ? el("button", { class: "btn btn-small", type: "button", onclick: async () => {
        if (await confirmDialog(`Remove the lock on ${l.table}?`, `Rows dated on or before ${l.through} can be changed again. The removal leaves a receipt.`, "Remove lock",
          () => withStepUp(() => locksApi.remove(workbook, l.id)))) await redraw();
      } }, "Remove") : null));
}

/** "Checks and locks…": the workbook's controls. `editor`: may change them; `tables` lists the
 *  workbook's tables for the lock form. */
export function controlsDialog(workbook: string, editor: boolean, tables: () => Promise<string[]> = async () => []): void {
  panelDialog("Checks and locks", async (body) => {
    const draw = async () => {
      const [checks, now, locks] = await Promise.all([checksApi.list(workbook), checksApi.run(workbook).catch(() => [] as CheckResult[]), locksApi.list(workbook)]);
      const result = (c: Check) => now.find((r) => r.name === c.name);
      const rows = checks.map((c) => {
        const r = result(c);
        return el("li", { class: "control-row" },
          el("div", { class: "control-main" },
            r ? checkMark(r) : el("span", { class: "check-mark" }, "not run"),
            el("strong", {}, c.name),
            c.description ? el("p", { class: "muted check-detail" }, c.description) : null,
            r && (r.message || r.error) ? el("p", { class: "muted check-detail mono" }, r.error ?? r.message ?? "") : null,
            el("details", { class: "rv-sql" }, el("summary", {}, "Query"), el("pre", { class: "mono" }, c.sql))),
          editor ? el("div", { class: "control-actions" },
            el("button", { class: "btn btn-small", type: "button", onclick: async () => { if (await editCheck(workbook, c)) await draw(); } }, "Change…"),
            el("button", { class: "btn btn-small", type: "button", onclick: async () => {
              if (await confirmDialog(`Remove check “${c.name}”?`, "Changesets stop running it from now on. The removal is recorded in the workbook's history.", "Remove", () => checksApi.remove(workbook, c.id))) await draw();
            } }, "Remove")) : null);
      });
      body.replaceChildren(
        el("section", { class: "settings-section", "aria-label": "Tie-out checks" },
          el("h3", { class: "controls-section-title" }, "Tie-out checks ", el("span", { class: "muted" }, String(checks.length))),
          el("p", { class: "dialog-lede" }, "Queries that must hold after every change an agent proposes. A changeset runs them after its change, before anything is written: the reviewer sees the results, and it cannot be approved while one fails."),
          rows.length ? el("ul", { class: "control-list" }, ...rows) : el("p", { class: "muted" }, editor ? "No checks yet. Add one for a total that must tie, such as a ledger that balances." : "No checks yet."),
          editor ? el("div", { class: "dialog-actions share-actions" },
            el("button", { class: "btn", type: "button", onclick: async () => { if (await editCheck(workbook, null)) await draw(); } }, "Add a check…")) : null),
        el("section", { class: "settings-section", "aria-label": "Period locks" },
          el("h3", { class: "controls-section-title" }, "Period locks ", el("span", { class: "muted" }, String(locks.length))),
          el("p", { class: "dialog-lede" }, "Rows dated on or before a day that no change may touch: not agents' changesets, not people's edits or SQL changes, not undo. Locking records a proof of the locked rows in a receipt; Verify recomputes it."),
          locks.length ? el("ul", { class: "control-list" }, ...locks.map((l) => lockRow(workbook, l, editor, draw))) : el("p", { class: "muted" }, editor ? "No locked periods. Lock one when a month or quarter closes." : "No locked periods."),
          editor ? el("div", { class: "dialog-actions share-actions" },
            el("button", { class: "btn", type: "button", onclick: async () => { if (await addLock(workbook, await tables().catch(() => []))) await draw(); } }, "Lock a period…")) : null));
    };
    try { await draw(); } catch (e) { toastError(e, body); }
  }, { lede: "What every governed change to this workbook must respect." });
}
