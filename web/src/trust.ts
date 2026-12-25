// Earned trust and the overwrite guard (docs/TEAMS.md). Every writer, an
// agent connection, a person or a sync, earns a record per column from what happened to what
// it wrote: kept, rejected, reverted, or overwritten by a person soon after. The review page
// says how often this agent's changes to each column were kept, and which values it would
// overwrite that a writer with a better record set. Owners turn the guard on per space.

import { http, seg, type SpaceListing } from "./api";
import { withStepUp } from "./agents";
import type { Guard, Scorecard, Trust, TrustPolicy } from "./protocol";
import { el, formDialog, openModal, panelDialog, refusal, toast, toastError, wrong } from "./ui";
import { selectBox } from "./shell/dropdown";

/** A writer's record against what it would overwrite, as the review page reads it. */
export type OverwriteView = {
  table: string; column: string; writer: string; writer_name?: string | null; cells: number;
  writer_trust: Trust; proposer_trust: Trust; contested: boolean;
};

export type TrustView = { proposer: Trust[]; overwrites: OverwriteView[]; policy: TrustPolicy };

export type AgentRecord = { records: Trust[]; kept: number; decided: number; rate?: number | null; min_outcomes: number; window_days: number };

export const trustApi = {
  space: (id: string) => http<TrustPolicy>("GET", `/api/spaces/${seg(id)}/trust`),
  setSpace: (id: string, p: { guard: Guard; window_days: number; min_outcomes: number; half_life_days: number }) =>
    http<TrustPolicy & { receipt?: { seq: number; hash: string; kid: string } }>("PUT", `/api/spaces/${seg(id)}/trust`, p),
  agent: (id: string) => http<AgentRecord>("GET", `/api/agents/${seg(id)}/trust`),
  approvers: (id: string, days = 90) => http<{ days: number; approvers: Scorecard[] }>("GET", `/api/spaces/${seg(id)}/approvers?days=${days}`),
};

const pct = (r: number) => `${Math.round(r * 100)}%`;
/** `status`, or "rows" for added and deleted rows. */
const colName = (c: string) => (c === "*" ? "rows" : c);

/** The rate decisions use: weighted by age when the space decays outcomes. */
const rateOf = (t: Trust) => t.weighted_rate ?? t.rate ?? 0;

/** A record in one short phrase: "kept 97% of 34", or that there is none yet. */
export function recordPhrase(t: Trust): string {
  if (!t.decided) return "no record yet";
  const weighted = t.weighted_rate !== undefined && t.weighted_rate !== null ? ` (${pct(t.weighted_rate)} with older outcomes counting less)` : "";
  return `kept ${pct(t.rate ?? 0)} of ${t.decided.toLocaleString()}${weighted}${t.established ? "" : " (too few to count)"}`;
}

/** The review page's track record: the agent's record on what it writes, and what it overwrites. */
export function trustSection(t: TrustView | undefined, agent: string): HTMLElement | null {
  if (!t) return null;
  const lines = t.proposer.map((r) => {
    const what = r.column === "*" ? `added or deleted rows of ${r.table}` : `${r.column}`;
    return el("li", { class: "check-line" },
      el("span", { class: `check-mark ${r.established && rateOf(r) >= 0.9 ? "check-pass" : ""}` }, r.decided ? pct(rateOf(r)) : "new"),
      el("span", {}, r.decided
        ? `This agent's changes to ${what} were kept ${pct(r.rate ?? 0)} of the time (${r.kept.toLocaleString()} of ${r.decided.toLocaleString()}).`
        : `This agent has no record on ${what} yet.`),
      r.decided ? el("span", { class: "muted check-detail" }, [r.rejected ? `${r.rejected} rejected` : "", r.reverted ? `${r.reverted} reverted` : "", r.overwritten ? `${r.overwritten} overwritten by a person` : ""].filter(Boolean).join(" · ") || "none rejected, reverted or overwritten") : null);
  });
  const contested = t.overwrites.filter((o) => o.contested);
  const others = t.overwrites.filter((o) => !o.contested);
  const who = (o: OverwriteView) => o.writer_name ?? o.writer.replace(/^(agent|user):/, "");
  const overwriteLine = (o: OverwriteView) => el("li", { class: "check-line" },
    el("span", { class: `check-mark ${o.contested ? "sample-warn" : ""}` }, `${o.cells.toLocaleString()} ${o.cells === 1 ? "value" : "values"}`),
    el("span", {}, `${colName(o.column)}: set by ${who(o)} (${recordPhrase(o.writer_trust)}); ${agent}: ${recordPhrase(o.proposer_trust)}.`));
  const guard = t.policy.guard;
  return el("section", { "aria-label": "Track record" },
    el("p", { class: "eyebrow" }, "Track record"),
    lines.length ? el("ul", { class: "check-list" }, ...lines) : el("p", { class: "muted" }, "This change writes no table columns."),
    contested.length ? el("div", { class: "rv-margin-note trust-contested", role: "note" },
      el("p", { class: "eyebrow" }, `Contested · ${contested.reduce((n, o) => n + o.cells, 0).toLocaleString()} values`),
      el("p", {}, guard === "off"
        ? "It overwrites values set by a writer with a better record on these columns."
        : "The space's overwrite guard flags these: they were set by a writer with a better record on these columns. Check them before approving."),
      el("ul", { class: "check-list" }, ...contested.map(overwriteLine))) : null,
    others.length ? el("details", { class: "rv-sql" }, el("summary", {}, `It overwrites values of ${others.length} other writer${others.length === 1 ? "" : "s"}`),
      el("ul", { class: "check-list" }, ...others.map(overwriteLine))) : null);
}

/** An agent connection's record in one line, for its row in Agent connections. */
export function recordLine(r: AgentRecord): HTMLElement {
  return el("span", { class: "agent-record muted" },
    r.decided ? `Changes kept ${pct(r.rate ?? 0)} of the time (${r.kept.toLocaleString()} of ${r.decided.toLocaleString()} decided)` : "No decided changes yet");
}

/** The connection's record per column. */
export function recordDialog(name: string, id: string, workbooks: { id: string; name: string }[]): void {
  const body = el("div", {}, el("p", { class: "muted" }, "Loading…"));
  const close = el("button", { class: "btn", type: "button" }, "Close");
  const dialog = el("div", { class: "dialog wide" }, el("h2", {}, `Record of “${name}”`),
    el("p", { class: "dialog-lede" }, "How often what this agent wrote was kept, per column. A change counts against it when a person rejects it, reverts it, or overwrites what it wrote within the space's window. Revised proposals do not count."),
    body, el("div", { class: "dialog-actions" }, close));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  close.focus();
  trustApi.agent(id).then((r) => {
    if (!r.records.length) { body.replaceChildren(el("p", { class: "muted" }, "No decided changes yet.")); return; }
    const book = (w: string) => workbooks.find((x) => x.id === w)?.name ?? w;
    body.replaceChildren(el("p", {}, recordLine(r)), el("table", { class: "result-table" },
      el("caption", { class: "sr-only" }, "Record per column"),
      el("thead", {}, el("tr", {}, ...["Workbook", "Column", "Kept", "Approved", "Rejected", "Reverted", "Overwritten", "Revised"].map((h) => el("th", { scope: "col" }, h)))),
      el("tbody", {}, ...r.records.map((t) => el("tr", {},
        el("td", {}, book(t.workbook)),
        el("td", { class: "mono" }, `${t.table}.${colName(t.column)}`),
        el("td", {}, t.decided ? `${pct(t.rate ?? 0)} (${t.kept} of ${t.decided})${t.established ? "" : " *"}` : "—"),
        el("td", {}, String(t.approved)), el("td", {}, String(t.rejected)), el("td", {}, String(t.reverted)),
        el("td", {}, String(t.overwritten)), el("td", {}, String(t.superseded)))))),
      el("p", { class: "muted check-detail" }, `* fewer than ${r.min_outcomes} outcomes: not counted by the overwrite guard yet. Overwrites count within ${r.window_days} days.`));
  }).catch((e) => body.replaceChildren(el("p", { class: "dialog-error" }, (e as Error).message)));
}

const GUARD_WORDS: Record<Guard, string> = {
  off: "Off: no change is refused or flagged for what it overwrites.",
  flag: "Flag: a change that overwrites values set by a writer with a better record on the column is marked contested on its review page.",
  refuse: "Refuse: such a change is turned away when the agent proposes it; nothing is recorded.",
};

/** "Overwrite guard…" in a space's settings. Owners edit; everyone with a role reads. */
export function trustDialog(space: SpaceListing): void {
  const owner = space.role === "owner";
  panelDialog("Overwrite guard", async (body) => {
    let p = await trustApi.space(space.id);
    const draw = () => {
      const change = el("button", { class: "btn btn-primary", type: "button" }, "Change…");
      change.addEventListener("click", async () => {
        let next: { guard: Guard; window_days: number; min_outcomes: number; half_life_days: number } | null = null;
        const v = await formDialog("Overwrite guard", [
          { name: "guard", label: "When a change overwrites better-kept values", type: "select", value: p.guard, options: [
            { value: "off", label: "Do nothing" }, { value: "flag", label: "Flag it as contested" }, { value: "refuse", label: "Refuse it" }] },
          { name: "window", label: "A person's overwrite counts within days", type: "number", value: String(p.window_days) },
          { name: "min", label: "Outcomes before a record counts", type: "number", value: String(p.min_outcomes) },
          { name: "half_life", label: "Older outcomes count half after days", type: "number", value: String(p.half_life_days ?? 0),
            hint: "0: every outcome counts the same. With 180, a record follows what a writer did in the last months more than what it did a year ago." },
        ], "Save", async (vals) => {
          const half = Math.floor(Number(vals.half_life || "0"));
          if (!(half >= 0 && half <= 3650)) return wrong("half_life", "A half-life is 0 to 3,650 days");
          next = { guard: vals.guard as Guard, window_days: Math.floor(Number(vals.window)), min_outcomes: Math.floor(Number(vals.min)), half_life_days: half };
          return await refusal(async () => {
            const res = await withStepUp(() => trustApi.setSpace(space.id, next!));
            p = res;
            toast(`Overwrite guard saved${res.receipt ? `; receipt #${res.receipt.seq}` : ""}`, "success");
          });
        });
        if (v) draw();
      });
      body.replaceChildren(
        el("p", { class: "dialog-lede" }, "Each writer earns a record per column from what happened to what it wrote: kept, rejected, reverted, or overwritten by a person soon after. The guard compares records when an agent's change would overwrite a value someone else set."),
        el("p", {}, el("strong", {}, GUARD_WORDS[p.guard])),
        el("p", { class: "muted" }, `A person's overwrite within ${p.window_days} days counts against the earlier writer. A record counts from ${p.min_outcomes} outcomes; a writer without one counts as below any writer with one.`
          + (p.half_life_days ? ` An outcome ${p.half_life_days} days old counts half.` : " Every outcome counts the same, however old.")),
        ...(owner ? [el("div", { class: "dialog-actions share-actions" }, change)] : []));
    };
    try { draw(); } catch (e) { toastError(e, body); }
  }, { lede: `What agents in “${space.name}” may overwrite.` });
}

/** "Approver scorecards…": for owners and auditors, whether sign-offs are a control or a stamp. */
export function scorecardsDialog(space: SpaceListing): void {
  panelDialog("Approver scorecards", async (body) => {
    const draw = async (days: number) => {
      const r = await trustApi.approvers(space.id, days);
      const pick = selectBox({ "aria-label": "Period" }, ...[30, 90, 365].map((d) => el("option", { value: String(d) }, `last ${d} days`)));
      pick.value = String(r.days);
      pick.addEventListener("change", () => void draw(Number(pick.value)).catch((e) => toastError(e, body)));
      const rows = r.approvers.map((s) => el("tr", {},
        el("td", {}, s.name ?? s.approver.replace(/^user:/, "")),
        el("td", { class: "mono" }, String(s.decided)),
        el("td", { class: "mono" }, `${s.approved} / ${s.rejected}`),
        el("td", { class: `mono ${s.held_rate !== undefined && s.held_rate !== null && s.held_rate < 0.9 ? "check-fail" : ""}` },
          s.held_rate !== undefined && s.held_rate !== null ? `${pct(s.held_rate)} (${s.reverted_after} reverted, ${s.overwritten_after} overwritten)` : "—"),
        el("td", { class: "mono" }, s.approved ? `${s.sampled} of ${s.approved}` : "—"),
        el("td", { class: `mono ${s.approved && s.quick / s.approved > 0.5 ? "sample-warn" : ""}`, title: s.approved && s.quick / s.approved > 0.5 ? "More than half of the approvals were quick" : false }, s.approved ? `${s.quick} of ${s.approved}` : "—"),
        el("td", { class: "mono" }, s.median_seconds !== undefined && s.median_seconds !== null ? `${Math.round(s.median_seconds)} s` : "—")));
      body.replaceChildren(
        el("p", { class: "dialog-lede" }, "Each person who decides on agents' changes: how many they decided, how often what they approved held (it was not reverted, or overwritten by a person within the window), how often they checked a sample first, and how many approvals came within a minute of the proposal."),
        el("label", { class: "field" }, el("span", {}, "Period"), pick),
        rows.length ? el("table", { class: "result-table" },
          el("caption", { class: "sr-only" }, "Approver scorecards"),
          el("thead", {}, el("tr", {}, ...["Person", "Decided", "Approved / rejected", "Approvals that held", "With a sample", "Within a minute", "Median time"].map((h) => el("th", { scope: "col" }, h)))),
          el("tbody", {}, ...rows)) : el("p", { class: "muted" }, "No decisions in this period."),
        el("p", { class: "muted check-detail" }, "A high share of approvals within a minute, with few samples, is what a rubber stamp looks like. Evidence packs carry these numbers for the period."));
    };
    await draw(90);
  }, { lede: `How people decide on agents' changes in “${space.name}”.` });
}
