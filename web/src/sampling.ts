// Sampled sign-off on the review page (docs/GOVERNED_SCALE_PLAN.md G1). A space's approval rule
// can ask that a large change be approved after a person checks a random sample of its rows.
// The server drew the sample after the change was fixed, from a seed it committed to in the
// receipt ledger; here the reviewer marks each sampled row correct or wrong, and reads what the
// marks say about the whole change, with the math stated plainly.

import { changesetApi, type ChangesetView, type SampleRowView, type SampleView } from "./changesets";
import { el, formDialog, toastError } from "./ui";

const pct = (x: number) => {
  const v = x * 100;
  return v >= 10 || Number.isInteger(v) ? `${Math.round(v * 10) / 10}%` : `${v.toFixed(2)}%`;
};

function cell(v: unknown): string {
  if (v === null || v === undefined) return "";
  return typeof v === "object" ? JSON.stringify(v) : String(v);
}

/** The words for a decision, as a chip. */
const DECISION: Record<string, { word: string; cls: string }> = {
  incomplete: { word: "Checking", cls: "" },
  accept: { word: "Supports approval", cls: "check-pass" },
  full_review: { word: "Check every row", cls: "sample-warn" },
  reject: { word: "Reject", cls: "check-fail" },
};

/** One sampled row: what the change does to it, in the redline's marks, and its verdict. */
function sampleRow(r: SampleRowView, canMark: boolean, mark: (r: SampleRowView, verdict: "correct" | "wrong" | "clear") => void): HTMLElement {
  const before = (r.before ?? {}) as Record<string, unknown>;
  const after = (r.after ?? {}) as Record<string, unknown>;
  const keys = Object.keys(r.kind === "delete" ? before : after).filter((k) => k !== "_rf_id" && k !== "_rf_ord");
  // A changed row shows the cells it changes; a new or deleted row its first few cells.
  const shown = r.kind === "update" ? keys.filter((k) => JSON.stringify(before[k]) !== JSON.stringify(after[k])) : keys.slice(0, 6);
  const gutter = r.kind === "update" ? "~" : r.kind === "insert" ? "+" : "−";
  const cells = shown.map((k) => el("span", { class: "sample-cell" }, el("span", { class: "muted" }, `${k} `),
    ...(r.kind === "update" ? [el("del", { class: "rl-old" }, cell(before[k])), el("ins", { class: "rl-new" }, cell(after[k]))]
      : r.kind === "delete" ? [el("del", {}, cell(before[k]))] : [cell(after[k])])));
  const verdict = r.verdict ?? null;
  const pick = (v: "correct" | "wrong") => el("button", {
    class: `btn btn-small${verdict === v ? (v === "correct" ? " sample-on-pass" : " sample-on-fail") : ""}`, type: "button", "aria-pressed": verdict === v ? "true" : "false",
    onclick: () => mark(r, verdict === v ? "clear" : v),
  }, v === "correct" ? "Correct" : "Wrong…");
  return el("li", { class: `sample-row rl-${r.kind === "update" ? "mod" : r.kind === "insert" ? "add" : "del"}-row${verdict ? ` sample-${verdict}` : ""}` },
    el("span", { class: "sample-gutter mono", "aria-label": r.kind }, gutter),
    el("span", { class: "sample-what mono" }, el("span", { class: "muted" }, `#${r.id}`), ...cells, r.band !== "all" ? el("span", { class: "muted sample-band" }, r.band) : null,
      r.amount !== undefined && r.amount !== null ? el("span", { class: "muted sample-band" }, `${r.amount.toLocaleString()}${r.certain ? " · always checked" : ""}`) : null),
    canMark ? el("span", { class: "sample-actions" }, pick("correct"), pick("wrong"))
      : el("span", { class: `check-mark ${verdict === "correct" ? "check-pass" : verdict === "wrong" ? "check-fail" : ""}` }, verdict === "correct" ? "✓ correct" : verdict === "wrong" ? "✗ wrong" : "not checked"),
    r.reason ? el("span", { class: "muted check-detail sample-reason" }, r.reason) : null);
}

/** What the marks say, with the math one click away. */
function verdictBox(s: SampleView): HTMLElement | null {
  const ev = s.evaluation;
  if (!ev) return null;
  const d = DECISION[ev.decision] ?? DECISION.incomplete;
  return el("div", { class: `sample-verdict${ev.decision === "reject" || ev.decision === "full_review" ? " rv-margin-note" : ""}`, role: "status" },
    el("p", {}, el("span", { class: `check-mark ${d.cls}` }, d.word), " ", ev.statement),
    el("details", { class: "rv-sql" }, el("summary", {}, "How this is worked out"),
      el("p", { class: "muted check-detail" }, ev.method),
      el("dl", { class: "rv-facts mono" },
        el("dt", {}, "changed rows (N)"), el("dd", {}, ev.population.toLocaleString()),
        el("dt", {}, "plan (n)"), el("dd", {}, ev.planned.toLocaleString()),
        el("dt", {}, "drawn"), el("dd", {}, ev.sampled.toLocaleString()),
        el("dt", {}, "wrong (k)"), el("dd", {}, ev.wrong.toLocaleString()),
        el("dt", {}, "tolerable"), el("dd", {}, pct(ev.tolerable)),
        el("dt", {}, "confidence"), el("dd", {}, pct(ev.confidence)),
        el("dt", {}, "upper bound"), el("dd", {}, pct(ev.upper)),
        el("dt", {}, "lower bound"), el("dd", {}, pct(ev.lower)))));
}

/**
 * The sampled check of a change: the rows to mark, the progress, and what the marks say.
 * `canMark`: this person decides on it (and is not the one the agent acts for).
 */
export function sampleSection(cs: ChangesetView, canMark: boolean, onChange: (next: SampleView) => void): HTMLElement | null {
  const s = cs.sample;
  if (!s) return null;
  const pending = cs.state === "pending";
  if (!s.drawn) {
    return el("section", { class: "sample", "aria-label": "Sampled check" },
      el("p", { class: "eyebrow" }, "Sampled check"),
      el("p", {}, `The space's approval rule asks for a check of about ${s.planned.toLocaleString()} rows picked at random from this change before it is approved.`),
      pending && canMark ? el("button", { class: "btn", type: "button", onclick: async (e: MouseEvent) => {
        const b = e.currentTarget as HTMLButtonElement;
        b.disabled = true;
        try { onChange(await changesetApi.drawSample(cs.workbook, cs.changeset)); } catch (err) { b.disabled = false; toastError(err, b); }
      } }, "Draw the sample") : null);
  }
  const rows = s.rows ?? [];
  const marked = rows.filter((r) => r.verdict).length;
  const live = pending && canMark;
  const mark = async (r: SampleRowView, verdict: "correct" | "wrong" | "clear") => {
    let reason: string | undefined;
    if (verdict === "wrong") {
      const v = await formDialog(`Row #${r.id} is wrong`, [{ name: "reason", label: "What is wrong with it? (optional)", type: "textarea" }], "Mark wrong");
      if (!v) return;
      reason = v.reason.trim() || undefined;
    }
    try { onChange(await changesetApi.markSample(cs.workbook, cs.changeset, [{ kind: r.kind, id: r.id, verdict, reason }])); } catch (e) { toastError(e); }
  };
  const strata = (s.strata ?? []).filter((x) => x.take > 0);
  const byAmount = s.method === "amount";
  // Sequential sampling: the marks leave the result open and the rule allows another look.
  const expand = live && s.expand_to ? el("button", { class: "btn", type: "button", onclick: async (e: MouseEvent) => {
    const b = e.currentTarget as HTMLButtonElement;
    b.disabled = true;
    try { onChange(await changesetApi.expandSample(cs.workbook, cs.changeset)); } catch (err) { b.disabled = false; toastError(err, b); }
  } }, `Draw more rows (${s.expand_to.toLocaleString()} in all)…`) : null;
  return el("section", { class: "sample", "aria-label": "Sampled check" },
    el("p", { class: "eyebrow" }, `Sampled check · ${marked} of ${rows.length || s.sampled} checked`),
    el("p", { class: "sample-lede" },
      `${(s.sampled ?? rows.length).toLocaleString()} of ${(s.population ?? 0).toLocaleString()} changed rows, picked at random after the change was fixed. `,
      s.commit_receipt ? `The seed was committed in receipt #${s.commit_receipt} before any row was picked. ` : "The seed was committed in the receipt ledger before any row was picked. ",
      live ? "Mark each row correct or wrong." : ""),
    el("progress", { class: "sample-progress", max: rows.length || 1, value: marked, "aria-label": "Rows checked" }),
    rows.length ? el("ol", { class: "sample-list" }, ...rows.map((r) => sampleRow(r, live, mark))) : el("p", { class: "muted" }, "People who can open this workbook see the sampled rows."),
    verdictBox(s),
    (s.stages ?? 1) > 1 ? el("p", { class: "muted check-detail" }, `Look ${s.stage ?? 1} of at most ${s.stages}. Each look is judged at a stricter confidence, so drawing more rows does not lower the bar.`) : null,
    expand,
    el("details", { class: "rv-sql" }, el("summary", {}, "How the rows were picked"),
      el("p", { class: "muted check-detail" }, byAmount
        ? `Rows are drawn in proportion to ${s.terms.amount_column ?? "their amount"}: rows of at least ${s.certain_above !== undefined && s.certain_above !== null ? s.certain_above.toLocaleString() : "the interval"} are always checked, the rest by the key -ln(u)/amount with u from sha256(seed:kind:row id). The tolerable rate (${pct(s.terms.tolerable_rate)}) is a share of the total amount${s.amount_total ? ` (${s.amount_total.toLocaleString()})` : ""}, at ${pct(s.terms.confidence)} confidence.${s.zero_amount_rows ? ` ${s.zero_amount_rows} changed row(s) have no amount and are never drawn: check them apart.` : ""}`
        : `Each row's key is sha256(seed:kind:row id); in each stratum the rows with the smallest keys are picked, each stratum at least at the plan's rate. Tolerable error ${pct(s.terms.tolerable_rate)} at ${pct(s.terms.confidence)} confidence${s.strata_column ? `, strata by ${s.strata_column}` : ""}.`),
      strata.length ? el("ul", { class: "check-list" }, ...strata.map((x) => el("li", { class: "check-line" },
        el("span", { class: "check-mark" }, `${x.take} of ${x.rows.toLocaleString()}`),
        el("span", {}, `${x.kind} · ${x.band}${x.low !== undefined && x.high !== undefined ? ` (${cell(x.low)} to ${cell(x.high)})` : ""}`)))) : null,
      el("dl", { class: "rv-facts mono" },
        el("dt", {}, "commitment"), el("dd", { title: s.commitment }, `${(s.commitment ?? "").slice(0, 16)}…`),
        s.seed ? el("dt", {}, "seed") : null, s.seed ? el("dd", {}, s.seed) : null,
        el("dt", {}, "population"), el("dd", { title: s.population_digest }, `${(s.population_digest ?? "").slice(0, 16)}…`))));
}

/** Whether the sample lets the Approve button work, and why not. */
export function sampleBlocks(cs: ChangesetView): string | null {
  const s = cs.sample;
  if (!s || cs.state !== "pending") return null;
  if (!s.drawn) return "Draw the sample and check its rows first";
  const d = s.evaluation?.decision;
  if (d === "incomplete") return `Check every sampled row first (${s.evaluation?.marked ?? 0} of ${s.evaluation?.sampled ?? 0})`;
  if (d === "reject") return "The sample shows too many wrong rows: request changes instead";
  return null;
}

/** The sample asks the approver to confirm a full review. */
export const needsFullReview = (cs: ChangesetView) => cs.sample?.evaluation?.decision === "full_review";
