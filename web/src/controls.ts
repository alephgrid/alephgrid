// Workbook controls of governed changes (docs/GOVERNED_SCALE_PLAN.md track B), in the
// Redline and Ledger style of review: tie-out checks every changeset must pass, and period
// locks no change may touch. Editors add, change and remove checks; people who decide on
// changes lock and unlock periods (each with a receipt and a proof anyone can verify).
// Everyone with access sees them. Key figures (track F): people who decide pin the numbers that
// matter; every changeset shows how it moves them, "Explain the move" splits a figure's change
// by writer, and the "AI-off view" recomputes the figures without agents' changes.

import { withStepUp } from "./agents";
import { api } from "./api";
import { changesetApi, checksApi, figuresApi, locksApi, showAmount, type AiOffView, type FigureNow, type MoveExplained } from "./changesets";
import type { Check, CheckResult, PeriodLock } from "./protocol";
import { personName, shortDay, shortStamp } from "./format";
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

// ------------------------------------------------------------------ key figures (track F)

const DAY = 86_400_000;

/** The children that are there (a dialog body built with optional parts). */
function present(...xs: (Node | string | null | undefined)[]): (Node | string)[] {
  return xs.filter((x): x is Node | string => x !== null && x !== undefined);
}

async function editFigure(workbook: string, existing: FigureNow | null): Promise<boolean> {
  const queries = await api.shareable(workbook).then((s) => s.queries.filter((q) => !q.params.length), () => []);
  const v = await formDialog(existing ? `Change “${existing.name}”` : "Pin a key figure", [
    { name: "name", label: "Name", value: existing?.name ?? "", placeholder: "e.g. Q1 commit" },
    { name: "source", label: "Comes from", type: "select", value: existing?.source ?? (queries.length ? "query" : "cell"),
      options: [{ value: "query", label: "A saved query (its first value)" }, { value: "cell", label: "A sheet cell" }] },
    queries.length
      ? { name: "query", label: "Saved query", type: "select", value: existing?.query || queries[0].id, options: queries.map((q) => ({ value: q.id, label: q.name })),
        hint: "A query without parameters; the first column of its first row is the figure." }
      : { name: "query", label: "Saved query", value: existing?.query ?? "", hint: "Save the query in the SQL workspace first (without parameters), then name it here." },
    { name: "cell", label: "Sheet cell", value: existing?.cell ?? "", placeholder: "e.g. Plan!B4", hint: "Used when the figure comes from a sheet cell." },
    { name: "unit", label: "Unit (optional)", value: existing?.unit ?? "", placeholder: "$, units, %", hint: "A symbol such as $ goes before the number, a word after it." },
    { name: "note", label: "What it is (optional)", value: existing?.note ?? "" },
  ], existing ? "Save" : "Pin", (vals) => refusal(async () => {
    const body = { name: vals.name.trim(), source: vals.source as "query" | "cell", query: vals.query.trim(), cell: vals.cell.trim(), unit: vals.unit.trim(), note: vals.note.trim() };
    const f = await withStepUp(() => existing ? figuresApi.update(workbook, existing.id, body) : figuresApi.add(workbook, body));
    toast(`${existing ? "Changed" : "Pinned"} “${f.name}”`, "success");
  }));
  return v !== null;
}

/** A figure's value as people read it. */
function valueText(f: { unit: string; value?: number | null; error?: string | null }): string {
  return f.value !== undefined && f.value !== null ? showAmount(f.unit, f.value) : f.error ? "cannot be computed" : "—";
}

/** "Since" buttons: a day, a week, 30 or 90 days. */
function periodPick(days: number, pick: (d: number) => void): HTMLElement {
  return el("div", { class: "period-pick", role: "group", "aria-label": "Period" }, el("span", { class: "eyebrow" }, "Since"),
    ...[1, 7, 30, 90].map((d) => el("button", { class: `btn btn-small${d === days ? " btn-primary" : ""}`, type: "button", "aria-pressed": String(d === days), onclick: () => pick(d) },
      d === 1 ? "a day ago" : `${d} days ago`)));
}

/** A link to a changeset's review page. */
function changesetLink(workbook: string, id: string, title?: string | null): HTMLElement {
  return el("a", { href: `/review/${encodeURIComponent(workbook)}/${encodeURIComponent(id)}` }, title ? `“${title}”` : `changeset ${id}`);
}

/** The move of a figure as a waterfall: the start, one bar per writer, what is not split, now. */
function waterfall(workbook: string, x: MoveExplained, redraw: () => void): HTMLElement {
  const unit = x.figure.unit;
  type Step = { label: string; from: number; to: number; kind: "total" | "up" | "down"; detail?: HTMLElement | null };
  const steps: Step[] = [];
  if (x.start !== null && x.now !== null) {
    let at = x.start;
    steps.push({ label: "At the start", from: at, to: at, kind: "total" });
    for (const b of x.buckets) {
      if (b.share === null) continue;
      steps.push({ label: b.name, from: at, to: at + b.share, kind: b.share >= 0 ? "up" : "down", detail: bucketItems(workbook, b, redraw) });
      at += b.share;
    }
    if (x.not_split !== null && Math.abs(x.not_split) > 1e-9) steps.push({ label: "Not split", from: at, to: at + x.not_split, kind: x.not_split >= 0 ? "up" : "down" });
    steps.push({ label: "Now", from: x.now, to: x.now, kind: "total" });
  } else {
    for (const b of x.buckets) if (b.share !== null) steps.push({ label: b.name, from: 0, to: b.share, kind: b.share >= 0 ? "up" : "down", detail: bucketItems(workbook, b, redraw) });
  }
  const points = steps.flatMap((s) => [s.from, s.to]);
  let lo = Math.min(...points), hi = Math.max(...points);
  if (hi - lo < 1e-9) { lo -= 1; hi += 1; }
  const pad = (hi - lo) * 0.05;
  lo -= pad; hi += pad;
  const pos = (v: number) => ((v - lo) / (hi - lo)) * 100;
  const rows = steps.flatMap((s) => {
    const left = s.kind === "total" ? 0 : Math.min(pos(s.from), pos(s.to));
    const width = s.kind === "total" ? pos(s.to) : Math.max(0.5, Math.abs(pos(s.to) - pos(s.from)));
    const row = el("li", { class: "wf-row" },
      el("span", {}, s.label),
      el("span", { class: "wf-track", "aria-hidden": "true" }, el("span", { class: `wf-bar wf-${s.kind}`, style: { left: `${left}%`, width: `${width}%` } })),
      el("span", { class: "wf-value" }, s.kind === "total" ? showAmount(unit, s.to) : showAmount(unit, s.to - s.from, true)));
    return s.detail ? [row, s.detail] : [row];
  });
  return el("ol", { class: "waterfall", "aria-label": `How ${x.figure.name} moved` }, ...rows);
}

/** The changes behind one writer's share, each with its receipt link and, for an agent's
 *  applied changeset, a Revert button. */
function bucketItems(workbook: string, b: MoveExplained["buckets"][number], redraw: () => void): HTMLElement | null {
  if (!b.changes.length && !b.refused.length && !b.skipped) return null;
  return el("li", {}, el("ul", { class: "wf-items" },
    ...b.changes.slice(0, 20).map((c) => el("li", {},
      el("span", { class: "mono muted" }, `rev ${c.revision}`),
      c.changeset ? changesetLink(workbook, c.changeset, c.title) : el("span", {}, c.op.replace(/_/g, " ")),
      c.table ? el("span", { class: "mono muted" }, c.table) : null,
      el("span", { class: "muted" }, shortStamp(c.at_ms)),
      c.changeset && c.state === "applied" ? el("button", { class: "btn btn-small", type: "button", onclick: async () => {
        if (!(await confirmDialog("Revert this change?", "It is taken back as a new change, refused if later work touched the same rows. The revert leaves a receipt.", "Revert",
          () => changesetApi.revert(workbook, c.changeset!)))) return;
        redraw();
      } }, "Revert") : null)),
    b.changes.length > 20 ? el("li", { class: "muted" }, `and ${b.changes.length - 20} more`) : null,
    ...b.refused.map((r) => el("li", { class: "muted" }, `rev ${r.revision} could not be taken back: ${r.reason}`)),
    b.skipped ? el("li", { class: "muted" }, b.skipped) : null));
}

/** "Explain the move": a figure's change since a day, split by who made it. */
function explainDialog(workbook: string, f: FigureNow): void {
  panelDialog(`Explain the move · ${f.name}`, async (body) => {
    let days = 7;
    const draw = async () => {
      body.replaceChildren(periodPick(days, (d) => { days = d; void draw(); }), el("p", { class: "muted" }, "Taking changes back in transactions that always roll back…"));
      try {
        const x = await figuresApi.explain(workbook, f.id, Date.now() - days * DAY);
        const move = x.move;
        body.replaceChildren(...present(
          periodPick(days, (d) => { days = d; void draw(); }),
          el("p", {}, move === null
            ? `Now ${x.now === null ? "—" : showAmount(x.figure.unit, x.now)}. The start of the period could not be computed, so only each writer's share is shown.`
            : `${showAmount(x.figure.unit, move, true)} since ${shortDay(x.since_ms)}: from ${showAmount(x.figure.unit, x.start!)} to ${showAmount(x.figure.unit, x.now!)}.`),
          x.buckets.length ? waterfall(workbook, x, () => void draw()) : el("p", { class: "muted" }, "No change in this period can be taken back here."),
          x.not_reversible_count ? el("details", { class: "rv-sql" }, el("summary", {}, `${x.not_reversible_count} change${x.not_reversible_count === 1 ? "" : "s"} counted in “not split”`),
            el("ul", { class: "wf-items" }, ...x.not_reversible.map((c) => el("li", {}, el("span", { class: "mono muted" }, `rev ${c.revision}`), el("span", {}, c.op.replace(/_/g, " ")),
              el("span", { class: "muted" }, c.writer), c.changeset ? changesetLink(workbook, c.changeset) : null)))) : null,
          ...x.notes.map((n) => el("p", { class: "muted check-detail" }, n))));
      } catch (e) { toastError(e, body); }
    };
    await draw();
  }, { lede: "Each writer's share is the figure now minus the figure without that writer's changes. Nothing is written." });
}

/** The difference a set of changes makes to one figure, as a cell. */
function diffCell(unit: string, d: number | null | undefined): HTMLElement {
  return el("td", { class: "num mono" }, d === null || d === undefined ? "—" : showAmount(unit, d, true));
}

/** "AI-off view": every key figure with the changes agents applied in a period taken back. */
function aiOffDialog(workbook: string): void {
  panelDialog("AI-off view", async (body) => {
    let days = 30;
    const draw = async () => {
      body.replaceChildren(periodPick(days, (d) => { days = d; void draw(); }), el("p", { class: "muted" }, "Taking agents' changes back in transactions that always roll back…"));
      try {
        const v: AiOffView = await figuresApi.aiOff(workbook, Date.now() - days * DAY);
        const unitOf = (id: string) => v.figures.find((f) => f.figure === id)?.unit ?? "";
        const head = (first: string) => el("thead", {}, el("tr", {}, el("th", { scope: "col" }, first), ...v.figures.map((f) => el("th", { scope: "col", class: "num" }, f.name))));
        body.replaceChildren(...present(
          periodPick(days, (d) => { days = d; void draw(); }),
          v.figures.length ? el("table", { class: "result-table aioff-table" },
            el("caption", { class: "sr-only" }, "Key figures with and without agents' changes"),
            el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Key figure"), el("th", { scope: "col", class: "num" }, "Reported"), el("th", { scope: "col", class: "num" }, "Without agents"), el("th", { scope: "col", class: "num" }, "Agents moved it"))),
            el("tbody", {}, ...v.figures.map((f) => el("tr", {},
              el("th", { scope: "row" }, f.name, f.error ? el("span", { class: "muted check-detail" }, ` (${f.error})`) : null),
              el("td", { class: "num mono" }, f.reported === null ? "—" : showAmount(f.unit, f.reported)),
              el("td", { class: "num mono" }, f.without_agents === null ? "—" : showAmount(f.unit, f.without_agents)),
              diffCell(f.unit, f.difference))))) : el("p", { class: "muted" }, "Pin a key figure first."),
          el("p", { class: "dialog-lede" }, `${v.agent_changesets} change${v.agent_changesets === 1 ? "" : "s"} applied from agents' proposals since ${shortDay(v.since_ms)}.`),
          v.by_agent.length ? el("section", { "aria-label": "By agent" }, el("h3", { class: "controls-section-title" }, "Leave one agent out"),
            el("table", { class: "result-table aioff-table" }, head("Agent connection"), el("tbody", {}, ...v.by_agent.map((a) => el("tr", {},
              el("th", { scope: "row" }, a.name, el("span", { class: "muted" }, ` · ${a.changesets} change${a.changesets === 1 ? "" : "s"}`), a.skipped ? el("span", { class: "muted check-detail" }, ` (${a.skipped})`) : null),
              ...a.values.map((x) => diffCell(unitOf(x.figure), x.difference))))))) : null,
          v.by_changeset.length ? el("section", { "aria-label": "By change" }, el("h3", { class: "controls-section-title" }, "Leave one change out"),
            el("table", { class: "result-table aioff-table" }, head("Change"), el("tbody", {}, ...v.by_changeset.map((c) => el("tr", {},
              el("th", { scope: "row" }, changesetLink(workbook, c.changeset, c.title), el("span", { class: "muted" }, `${c.agent ? ` · ${c.agent}` : ""}${c.at_ms ? ` · ${shortDay(c.at_ms)}` : ""}`),
                c.refused.length ? el("span", { class: "muted check-detail" }, ` (could not be taken back: ${c.refused[0].reason})`) : null),
              ...c.values.map((x) => diffCell(unitOf(x.figure), x.difference))))))) : null,
          v.not_taken_back.length ? el("details", { class: "rv-sql" }, el("summary", {}, `${v.not_taken_back.length} agent change${v.not_taken_back.length === 1 ? "" : "s"} not taken back here`),
            el("ul", { class: "wf-items" }, ...v.not_taken_back.map((c) => el("li", {}, c.changeset ? changesetLink(workbook, c.changeset, c.title) : el("span", {}, `rev ${c.revision}`), el("span", { class: "muted" }, shortDay(c.at_ms)))))) : null,
          ...v.notes.map((n) => el("p", { class: "muted check-detail" }, n))));
      } catch (e) { toastError(e, body); }
    };
    await draw();
  }, { lede: "Each key figure as reported, and recomputed with the changes agents' changesets applied in the period taken back." });
}

function figuresSection(workbook: string, editor: boolean, figures: FigureNow[], redraw: () => Promise<void>): HTMLElement {
  const rows = figures.map((f) => el("li", { class: "control-row" },
    el("div", { class: "control-main" },
      el("strong", {}, f.name),
      el("span", { class: "mono" }, valueText(f)),
      el("p", { class: "muted check-detail" }, f.source === "cell" ? `Sheet cell ${f.cell}` : "From a saved query", f.note ? ` · ${f.note}` : ""),
      f.error ? el("p", { class: "muted check-detail" }, f.error) : null),
    el("div", { class: "control-actions" },
      el("button", { class: "btn btn-small", type: "button", onclick: () => explainDialog(workbook, f) }, "Explain the move…"),
      editor ? el("button", { class: "btn btn-small", type: "button", onclick: async () => { if (await editFigure(workbook, f)) await redraw(); } }, "Change…") : null,
      editor ? el("button", { class: "btn btn-small", type: "button", onclick: async () => {
        if (await confirmDialog(`Unpin “${f.name}”?`, "Changesets stop showing how they move it, and exposure budgets on it stop counting. The removal leaves a receipt.", "Unpin",
          () => withStepUp(() => figuresApi.remove(workbook, f.id)))) await redraw();
      } }, "Unpin") : null)));
  return el("section", { class: "settings-section", "aria-label": "Key figures" },
    el("h3", { class: "controls-section-title" }, "Key figures ", el("span", { class: "muted" }, String(figures.length))),
    el("p", { class: "dialog-lede" }, "The numbers that matter here: a saved query or a sheet cell. Every changeset shows how much it moves them before anyone approves it. Pinning one needs the right to decide on changes."),
    rows.length ? el("ul", { class: "control-list" }, ...rows) : el("p", { class: "muted" }, editor ? "No key figures yet. Pin one, such as this quarter's commit or an allowance." : "No key figures yet."),
    el("div", { class: "dialog-actions share-actions" },
      editor ? el("button", { class: "btn", type: "button", onclick: async () => { if (await editFigure(workbook, null)) await redraw(); } }, "Pin a figure…") : null,
      figures.length ? el("button", { class: "btn", type: "button", onclick: () => aiOffDialog(workbook) }, "AI-off view…") : null));
}

/** "Checks and locks…": the workbook's controls. `editor`: may change them; `tables` lists the
 *  workbook's tables for the lock form. */
export function controlsDialog(workbook: string, editor: boolean, tables: () => Promise<string[]> = async () => []): void {
  panelDialog("Checks and locks", async (body) => {
    const draw = async () => {
      const [checks, now, locks, figures] = await Promise.all([checksApi.list(workbook), checksApi.run(workbook).catch(() => [] as CheckResult[]), locksApi.list(workbook),
        figuresApi.list(workbook).catch(() => [] as FigureNow[])]);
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
            el("button", { class: "btn", type: "button", onclick: async () => { if (await addLock(workbook, await tables().catch(() => []))) await draw(); } }, "Lock a period…")) : null),
        figuresSection(workbook, editor, figures, draw));
    };
    try { await draw(); } catch (e) { toastError(e, body); }
  }, { lede: "What every governed change to this workbook must respect." });
}
