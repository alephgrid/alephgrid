// Review (backlog E4; docs/DESIGN.md "Redline and Ledger"). The reviewer's home: the inbox of
// changes agents proposed, and one page per changeset that draws the change like a
// proofreader's redline (added rows green with a "+" gutter, deleted rows struck through,
// changed cells with the new value highlighted and the old one struck above it). Deciding
// opens a sign-off sheet: one sentence saying exactly what will be applied, then the passkey
// when the person has one. An applied change shows its receipt stub.

import { withStepUp } from "./agents";
import { api } from "./api";
import { readOnly } from "./roles";
import { changesetApi, type BatchOutcome, type BatchResult, type ChangesetPolicy, type ChangesetView, type InboxItem } from "./changesets";
import { checkLine } from "./controls";
import { shortStamp as stamp } from "./format";
import { icon } from "./icons";
import { el, formDialog, openModal, toast, toastError } from "./ui";

type Navigate = (path: string) => void;
type Effect = ChangesetView["samples"][number];

/** A two-letter monogram in a fixed hue for an agent (shape tells agents from people). */
export function agentTile(name: string): HTMLElement {
  const words = name.replace(/^agent:/, "").split(/[\s_-]+/).filter(Boolean);
  const letters = (words.length > 1 ? words[0][0] + words[1][0] : (words[0] ?? "?").slice(0, 2)).toUpperCase();
  let h = 0;
  for (const c of name) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return el("span", { class: `agent-tile agent-hue-${h % 6}`, "aria-hidden": "true" }, letters);
}

/** GitHub-style diffstat: five segments shared by added, changed and deleted rows. */
function diffstat(t: { inserted: number; updated: number; deleted: number }): HTMLElement {
  const total = t.inserted + t.updated + t.deleted;
  const share = (n: number) => (total ? Math.round((n / total) * 5) : 0);
  let add = share(t.inserted), mod = share(t.updated), del = share(t.deleted);
  while (add + mod + del > 5) { if (mod) mod--; else if (add) add--; else del--; }
  const cells = [...Array(add).fill("add"), ...Array(mod).fill("mod"), ...Array(del).fill("del")];
  while (cells.length < 5) cells.push("none");
  return el("span", { class: "diffstat", "aria-hidden": "true" }, ...cells.map((k) => el("i", { class: `ds-${k}` })));
}

function counts(t: { inserted: number; updated: number; deleted: number; created?: boolean }): string {
  const parts: string[] = [];
  if (t.created) parts.push("new table");
  if (t.inserted) parts.push(`+${t.inserted.toLocaleString()}`);
  if (t.updated) parts.push(`~${t.updated.toLocaleString()}`);
  if (t.deleted) parts.push(`−${t.deleted.toLocaleString()}`);
  return parts.join(" ") || "no rows";
}

function text(v: unknown): string {
  if (v === null || v === undefined) return "";
  return typeof v === "object" ? JSON.stringify(v) : String(v);
}

function ago(ms: number): string {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return new Date(ms).toLocaleDateString();
}

/** The redline of one table: every sampled row, marked by what happens to it. */
function redline(t: Effect): HTMLElement {
  const sampleCols = [t.sample_inserted[0], t.sample_updated_after[0], t.sample_deleted[0]].find(Boolean);
  // `columns` are "name: TYPE"; the sample rows are keyed by name.
  const cols = (t.columns.length ? t.columns.map((c) => c.split(": ")[0]) : Object.keys(sampleCols ?? {})).filter((c) => c !== "_rf_id" && c !== "_rf_ord");
  const head = el("tr", {}, el("th", { class: "rl-gutter", scope: "col" }, el("span", { class: "sr-only" }, "Change")), ...cols.map((c) => el("th", { scope: "col" }, c)));
  const rows: HTMLElement[] = [];
  // Pair each changed row with its old values by row id (position only as a fallback).
  const byId = new Map(t.sample_updated_before.map((r) => [JSON.stringify(r._rf_id), r]));
  t.sample_updated_after.forEach((after, i) => {
    const before = byId.get(JSON.stringify(after._rf_id)) ?? t.sample_updated_before[i] ?? {};
    rows.push(el("tr", { class: "rl-mod" }, el("td", { class: "rl-gutter", "aria-label": "changed" }, "~"), ...cols.map((c) => {
      const changed = JSON.stringify(before[c]) !== JSON.stringify(after[c]);
      return changed
        ? el("td", { class: "rl-cell-mod" }, el("del", { class: "rl-old" }, text(before[c])), el("ins", { class: "rl-new" }, text(after[c])))
        : el("td", {}, text(after[c]));
    })));
  });
  for (const r of t.sample_inserted) rows.push(el("tr", { class: "rl-add" }, el("td", { class: "rl-gutter", "aria-label": "added" }, "+"), ...cols.map((c) => el("td", {}, text(r[c])))));
  for (const r of t.sample_deleted) rows.push(el("tr", { class: "rl-del" }, el("td", { class: "rl-gutter", "aria-label": "deleted" }, "−"), ...cols.map((c) => el("td", {}, el("del", {}, text(r[c]))))));
  const shown = t.sample_inserted.length + t.sample_updated_after.length + t.sample_deleted.length;
  const total = t.inserted + t.updated + t.deleted;
  return el("div", { class: "rl" },
    rows.length
      ? el("table", { class: "rl-table", "aria-label": `Changes to ${t.table}` }, el("thead", {}, head), el("tbody", {}, ...rows))
      : el("p", { class: "muted rl-empty" }, t.created ? `A new table with columns ${t.columns.map((c) => c.split(": ")[0]).join(", ")}.` : "No rows change."),
    total > shown ? el("p", { class: "muted rl-more" }, `Showing ${shown.toLocaleString()} of ${total.toLocaleString()} changed rows. Approving applies all of them, exactly as previewed.`) : null);
}

/** The proposer as people read it: the agent's name when known. */
function who(cs: ChangesetView): string {
  return cs.proposer_name ?? cs.proposer.replace(/^agent:/, "agent ");
}

/** The person who decided, as people read it (the local user of a server without sign-in is "you"). */
function signer(cs: ChangesetView): string | null {
  if (!cs.decided_by) return null;
  if (cs.decided_by === "local") return "you";
  return cs.decided_by_name ?? cs.decided_by.replace(/^user:/, "");
}

/** What happened to a decided change, in one sentence (the decision bar says it after the fact). */
function outcome(cs: ChangesetView): string {
  const total = cs.samples.reduce((n, t) => n + t.inserted + t.updated + t.deleted, 0);
  const tables = cs.samples.map((t) => t.table).join(", ") || "this workbook";
  const what = total ? `${total.toLocaleString()} row change${total === 1 ? "" : "s"}` : "This change";
  switch (cs.state) {
    case "applied": return `${total ? "Applied " + what : "Applied this change"} to ${tables} in revision ${cs.applied_revision ?? "?"}, proposed by ${who(cs)}.`;
    case "reverted": return `Applied to ${tables}, then reverted as a new change. Proposed by ${who(cs)}.`;
    case "rejected": return `Sent back to ${who(cs)} with a request for changes. Nothing was written.`;
    case "withdrawn": return `Withdrawn by ${who(cs)}, usually for a newer proposal. Nothing was written.`;
    case "stale": return "The data moved since the preview, so nothing was written. Request changes so the agent proposes it again.";
    case "failed": return "It could not be applied. Nothing was written.";
    default: return sentence(cs);
  }
}

/** The receipt of an applied (or reverted) change: the moment it became a record. */
function receiptCard(cs: ChangesetView): HTMLElement | null {
  if (cs.state !== "applied" && cs.state !== "reverted") return null;
  const by = signer(cs);
  const at = cs.decided_at ? stamp(cs.decided_at) : null;
  const signed = by ? `signed by ${by}${at ? ` on ${at}` : ""}` : at ? `signed on ${at}` : "signed";
  return el("section", { class: `receipt${cs.state === "reverted" ? " reverted" : ""}`, "aria-label": "Receipt" },
    el("div", { class: "receipt-head" }, el("span", { class: "seal-mark", "aria-hidden": "true" }),
      el("p", { class: "receipt-title" }, cs.state === "reverted" ? "Applied, then reverted" : "Signed and applied")),
    el("p", { class: "receipt-sentence" }, `Applied in revision ${cs.applied_revision ?? "?"}, ${signed}.`),
    el("dl", { class: "rv-facts mono" },
      cs.receipt ? el("dt", {}, "receipt") : null, cs.receipt ? el("dd", { title: cs.receipt.hash }, `#${cs.receipt.seq} · ${cs.receipt.hash.slice(0, 12)}…`) : null,
      el("dt", {}, "effect"), el("dd", { title: cs.digest }, `${cs.digest.slice(0, 12)}…`),
      el("dt", {}, "revision"), el("dd", {}, `${cs.base_revision} → ${cs.applied_revision ?? "?"}`)),
    cs.receipt ? null : el("p", { class: "receipt-note" }, "Evidence packs for this period include its receipt."));
}

/** Approvals still missing before a `require` rule applies the change (0: this one applies it). */
function missing(p: ChangesetPolicy | undefined): number {
  if (!p?.rule || p.rule.action !== "require") return 0;
  return Math.max(0, p.needed - p.approvals.length - 1);
}

/** What applying means, in one sentence (the sign-off sheet and the receipt say the same). */
function sentence(cs: ChangesetView): string {
  const total = cs.samples.reduce((n, t) => n + t.inserted + t.updated + t.deleted, 0);
  const tables = cs.samples.map((t) => t.table).join(", ") || "this workbook";
  const what = total ? `${total.toLocaleString()} row change${total === 1 ? "" : "s"}` : "this change";
  const left = cs.state === "pending" ? missing(cs.policy) : 0;
  if (left > 0) return `Approve ${what} to ${tables}, from revision ${cs.base_revision}, proposed by ${who(cs)}. It applies after ${left} more approval${left === 1 ? "" : "s"}.`;
  return `Apply ${what} to ${tables}, from revision ${cs.base_revision}, proposed by ${who(cs)}.`;
}

/** The approval rule that applies, and who has approved so far. */
function policySection(cs: ChangesetView): HTMLElement | null {
  const p = cs.policy;
  if (!p) return null;
  const rule = p.rule;
  const what = !rule ? "No approval rule matches: one person who decides approves it."
    : rule.action === "require" ? `Rule “${rule.name}”: ${p.needed} approval${p.needed === 1 ? "" : "s"} from different ${rule.role ? `${rule.role}s` : "people who decide"}, never the person the agent acts for.`
    : rule.action === "block" ? `Rule “${rule.name}” refuses this change: it cannot be approved.`
    : `Rule “${rule.name}” approved it automatically.`;
  return el("section", { "aria-label": "Approval", class: rule?.action === "block" ? "rv-margin-note" : "" },
    el("p", { class: "eyebrow" }, rule?.action === "require" ? `Approval · ${p.approvals.length} of ${p.needed}` : "Approval"),
    el("p", {}, what),
    p.approvals.length ? el("ul", { class: "check-list" }, ...p.approvals.map((a) => el("li", { class: "check-line" },
      el("span", { class: "check-mark check-pass" }, "✓ approved"),
      el("span", {}, `${a.name ?? a.approver.replace(/^user:/, "")} (${a.role}) · ${ago(a.at_ms)}`)))) : null,
    ...p.skipped.map((s) => el("p", { class: "muted check-detail" }, s)),
    rule ? el("p", { class: "muted mono check-detail", title: rule.digest }, `rule ${rule.digest.slice(0, 12)}…`) : null);
}

/** The sign-off sheet: read the sentence, then sign (the passkey prompt follows when needed). */
function signOff(cs: ChangesetView): Promise<boolean> {
  return new Promise((resolve) => {
    const sign = el("button", { class: "btn btn-primary", type: "button" }, "Sign and apply");
    const cancel = el("button", { class: "btn", type: "button" }, "Cancel");
    const checks = cs.checks ?? [];
    const dialog = el("div", { class: "dialog signoff", "aria-label": "Sign off this change" },
      el("p", { class: "eyebrow" }, "Sign-off"),
      el("p", { class: "signoff-sentence" }, sentence(cs)),
      el("dl", { class: "rv-facts mono" },
        ...cs.samples.flatMap((t) => [el("dt", {}, t.table), el("dd", {}, counts(t))]),
        checks.length ? el("dt", {}, "checks") : null, checks.length ? el("dd", {}, `${checks.filter((c) => c.ok).length} of ${checks.length} pass`) : null,
        el("dt", {}, "effect"), el("dd", { title: cs.digest }, `${cs.digest.slice(0, 12)}…`)),
      el("p", { class: "muted" }, "Your decision is recorded in the receipt ledger with your name. If you have a passkey, your browser asks for it next."),
      el("div", { class: "dialog-actions" }, cancel, sign));
    const modal = openModal(dialog, () => { modal.close(); resolve(false); });
    sign.addEventListener("click", () => { modal.close(); resolve(true); });
    cancel.addEventListener("click", () => { modal.close(); resolve(false); });
    sign.focus();
  });
}

/** The approve button's words: the Nth approval applies, the ones before it are recorded. */
function approveLabel(cs: ChangesetView): string {
  const p = cs.policy;
  if (p?.rule?.action === "require" && p.needed > 1) return `Approve (${Math.min(p.approvals.length + 1, p.needed)} of ${p.needed})…`;
  return "Approve…";
}

/** `/review/{workbook}/{changeset}` */
export async function reviewPage(app: HTMLElement, workbook: string, id: string, navigate: Navigate): Promise<void> {
  const [first, role] = await Promise.all([
    changesetApi.get(workbook, id),
    // Viewers and auditors read the change but cannot decide (the server refuses them too).
    api.get(workbook).then((w) => w.role, () => null),
  ]);
  let cs: ChangesetView = first;
  const viewOnly = readOnly(role);
  let current = 0;
  const page = el("main", { class: "rv", "aria-label": "Review change" });
  app.replaceChildren(page);
  const decide = async (f: () => Promise<ChangesetView>, done: string) => {
    try {
      cs = await withStepUp(f);
      toast(cs.state === "stale" ? "The data moved since the preview; nothing was written" : cs.state === "pending" && cs.note ? cs.note : done, cs.state === "stale" ? "info" : "success");
      // The approval rule and approvals so far come with the full view.
      if (cs.state === "pending") cs = await changesetApi.get(workbook, id);
      draw();
    } catch (e) { toastError(e, page); }
  };
  const failing = () => (cs.checks ?? []).filter((c) => !c.ok);
  const approve = async () => {
    if (cs.state !== "pending") return;
    if (failing().length) { toast("A tie-out check fails with this change; it cannot be approved. Request changes instead.", "info"); return; }
    if (cs.policy?.rule?.action === "block") { toast(`The rule “${cs.policy.rule.name}” refuses this change; reject it instead.`, "info"); return; }
    if (await signOff(cs)) await decide(() => changesetApi.decideSigned(workbook, id, true), "Applied and signed");
  };
  const requestChanges = async () => {
    if (cs.state !== "pending" && cs.state !== "stale") return;
    const v = await formDialog("Request changes", [{ name: "comment", label: "What should the agent change?", type: "textarea" }], "Send to the agent", async (vals) => (vals.comment.trim() ? null : "Say what to change, so the agent can revise it"));
    if (v) await decide(() => changesetApi.decideSigned(workbook, id, false, v.comment.trim()), "Sent back to the agent with your comment");
  };
  const revert = async () => { if (cs.state === "applied") await decide(() => changesetApi.revert(workbook, id), "Reverted"); };
  const draw = () => {
    const t = cs.samples[current];
    const pending = cs.state === "pending";
    const tables = el("nav", { class: "rv-tables", "aria-label": "Tables this change touches" },
      ...cs.samples.map((s, i) => el("button", { class: `rv-table${i === current ? " active" : ""}`, type: "button", "aria-current": i === current ? "true" : "false",
        onclick: () => { current = i; draw(); } }, el("span", { class: "mono rv-table-name" }, s.table), diffstat(s), el("span", { class: "rv-counts mono" }, counts(s)))));
    const side = el("aside", { class: "rv-side", "aria-label": "About this change" },
      receiptCard(cs),
      cs.rationale ? el("section", {}, el("p", { class: "eyebrow" }, "Why"), el("blockquote", { class: "rv-rationale" }, cs.rationale)) : null,
      cs.taint.length ? el("section", { class: "rv-margin-note", role: "note" }, el("p", { class: "eyebrow" }, "Look closely"),
        el("p", {}, "While preparing this, the agent read text that could carry instructions to it: ", cs.taint.join("; "), ".")) : null,
      cs.checks?.length ? el("section", { class: failing().length ? "rv-margin-note" : "", "aria-label": "Tie-out checks" },
        el("p", { class: "eyebrow" }, `Checks · ${cs.checks.length - failing().length} of ${cs.checks.length} pass`),
        el("ul", { class: "check-list" }, ...cs.checks.map(checkLine)),
        failing().length && pending ? el("p", {}, "It cannot be approved while a check fails. Request changes so the agent revises it.") : null) : null,
      pending ? policySection(cs) : null,
      cs.reason ? el("section", { class: cs.state === "stale" ? "rv-margin-note" : "" }, el("p", { class: "eyebrow" }, "Note"), el("p", {}, cs.reason)) : null,
      cs.op.sql ? el("details", { class: "rv-sql" }, el("summary", {}, "The operation"), el("pre", { class: "mono" }, cs.op.sql)) : null,
      cs.state === "applied" || cs.state === "reverted" ? null : el("section", {}, el("p", { class: "eyebrow" }, "Evidence"),
        el("dl", { class: "rv-facts mono" },
          el("dt", {}, "effect"), el("dd", { title: cs.digest }, `${cs.digest.slice(0, 12)}…`),
          el("dt", {}, "base"), el("dd", {}, `revision ${cs.base_revision}`))),
      keyHints());
    page.replaceChildren(
      el("header", { class: "rv-head" },
        el("a", { class: "rv-back", href: "/review", onclick: (e: MouseEvent) => { e.preventDefault(); navigate("/review"); } }, icon("arrowLeft", 14), "Review"),
        el("p", { class: "eyebrow" }, "Changeset ", el("span", { class: "mono" }, cs.changeset), ` · proposed ${stamp(cs.created_at)}`),
        el("h1", { class: "rv-title" }, cs.title),
        el("p", { class: "rv-meta" }, agentTile(cs.proposer_name ?? cs.proposer), el("span", {}, `proposed by ${who(cs)}`),
          el("span", { class: `state-chip state-${cs.state}` }, cs.state))),
      // One table: its name and counts sit above the redline instead of in a column of their own.
      el("div", { class: `rv-body${cs.samples.length > 1 ? "" : " single"}` }, cs.samples.length > 1 ? tables : null,
        el("section", { class: "rv-diff", "aria-label": "The change" },
          t && cs.samples.length === 1 ? el("p", { class: "rv-caption" }, el("span", { class: "mono" }, t.table), diffstat(t), el("span", { class: "mono muted" }, counts(t))) : null,
          t ? redline(t) : el("p", { class: "muted" }, "This change touches no table rows.")),
        side),
      el("footer", { class: `rv-bar${pending ? "" : " decided"}` },
        el("span", { class: "rv-sentence" }, outcome(cs)),
        el("span", { class: "rv-bar-actions" },
          viewOnly ? el("span", { class: "muted" }, role === "auditor" ? "Auditors read changes; they do not decide them." : "View only: you cannot decide on changes here.") : null,
          !viewOnly && cs.state === "applied" ? el("button", { class: "btn", type: "button", onclick: revert }, "Revert") : null,
          !viewOnly && (pending || cs.state === "stale") ? el("button", { class: "btn", type: "button", onclick: requestChanges }, "Request changes…") : null,
          !viewOnly && pending ? el("button", { class: "btn btn-primary", type: "button", onclick: approve, disabled: failing().length > 0,
            title: failing().length ? "A tie-out check fails with this change" : undefined }, approveLabel(cs)) : null)));
  };
  /** The keys that do something here: deciding only while it waits, tables only when there are several. */
  const keyHints = (): HTMLElement | null => {
    const decide = !viewOnly && cs.state === "pending";
    const tables = cs.samples.length > 1;
    if (!decide && !tables) return null;
    const hint = (keys: string[], what: string) => el("span", {}, ...keys.map((k) => el("kbd", {}, k)), what);
    return el("p", { class: "rv-keys muted" },
      decide ? hint(["a"], "approve") : null, decide ? hint(["r"], "request changes") : null, tables ? hint(["j", "k"], "next or previous table") : null);
  };
  const keys = (e: KeyboardEvent) => {
    if (!page.isConnected) { document.removeEventListener("keydown", keys); return; }
    if (e.metaKey || e.ctrlKey || e.altKey || (e.target as HTMLElement).closest("input, textarea, select, [role=dialog]")) return;
    if (e.key === "a" && !viewOnly && cs.state === "pending") { e.preventDefault(); void approve(); }
    else if (e.key === "r" && !viewOnly && (cs.state === "pending" || cs.state === "stale")) { e.preventDefault(); void requestChanges(); }
    else if ((e.key === "j" || e.key === "k") && cs.samples.length > 1) { current = (current + (e.key === "j" ? 1 : cs.samples.length - 1)) % cs.samples.length; draw(); }
  };
  document.addEventListener("keydown", keys);
  draw();
}

type Totals = { inserted: number; updated: number; deleted: number };
const totalOf = (i: InboxItem): Totals => i.effect.reduce((acc, t) => ({ inserted: acc.inserted + t.inserted, updated: acc.updated + t.updated, deleted: acc.deleted + t.deleted }), { inserted: 0, updated: 0, deleted: 0 });

/** The batch sign-off sheet: every change listed, then one sentence for all of them. */
function batchSignOff(chosen: InboxItem[]): Promise<boolean> {
  return new Promise((resolve) => {
    const rows = chosen.length;
    const sum = chosen.reduce((n, i) => { const t = totalOf(i); return n + t.inserted + t.updated + t.deleted; }, 0);
    const books = new Set(chosen.map((i) => i.workbook)).size;
    const sign = el("button", { class: "btn btn-primary", type: "button" }, `Sign and apply ${rows}`);
    const cancel = el("button", { class: "btn", type: "button" }, "Cancel");
    const dialog = el("div", { class: "dialog signoff", "aria-label": "Sign off these changes" },
      el("p", { class: "eyebrow" }, `Sign-off · ${rows} changes`),
      el("ol", { class: "batch-list" }, ...chosen.map((i) => el("li", {}, el("strong", {}, i.title), el("span", { class: "muted mono" }, ` ${counts(totalOf(i))} · ${i.effect.map((t) => t.table).join(", ")}`)))),
      el("p", { class: "signoff-sentence" }, `Apply ${rows} changes (${sum.toLocaleString()} row change${sum === 1 ? "" : "s"}) in ${books} workbook${books === 1 ? "" : "s"}, each exactly as previewed, in the order they were proposed.`),
      el("p", { class: "muted" }, "Each change gets its own receipt with your name. It stops at the first change that cannot apply (the data moved, a check fails, a rule needs more people) and tells you which; the ones after it stay waiting. If you have a passkey, your browser asks for it once."),
      el("div", { class: "dialog-actions" }, cancel, sign));
    const modal = openModal(dialog, () => { modal.close(); resolve(false); });
    sign.addEventListener("click", () => { modal.close(); resolve(true); });
    cancel.addEventListener("click", () => { modal.close(); resolve(false); });
    sign.focus();
  });
}

/** What a batch did, change by change. */
function batchReport(out: BatchOutcome, titles: Map<string, string>, onClose: () => void): void {
  const word = (r: BatchResult) => r.state === "applied" ? "✓ applied" : r.state === "pending" ? "✓ approval recorded" : r.state === "not_decided" ? "not decided" : `✗ ${r.state}`;
  const close = el("button", { class: "btn btn-primary", type: "button" }, "Done");
  const dialog = el("div", { class: "dialog wide", "aria-label": "Batch approval" },
    el("h2", {}, out.stopped ? "Stopped before the end" : "Approved"),
    out.stopped ? el("p", { class: "rv-margin-note" }, `It stopped at “${out.stopped.title ?? titles.get(out.stopped.changeset) ?? out.stopped.changeset}”: ${out.stopped.reason}. The changes after it were not decided.`) : null,
    el("ul", { class: "check-list" }, ...out.results.map((r) => el("li", { class: "check-line" },
      el("span", { class: `check-mark ${r.state === "applied" || r.state === "pending" ? "check-pass" : r.state === "not_decided" ? "" : "check-fail"}` }, word(r)),
      el("span", {}, r.title ?? titles.get(r.changeset) ?? r.changeset, r.receipt ? el("span", { class: "muted mono" }, ` · receipt #${r.receipt.seq}`) : null),
      r.note || (r.reason && r.state !== "applied") ? el("span", { class: "muted check-detail" }, r.note ?? r.reason ?? "") : null))),
    out.passkey_signed ? el("p", { class: "muted" }, `Signed with your passkey once for the whole list${out.receipt ? ` (receipt #${out.receipt.seq})` : ""}.`) : null,
    el("div", { class: "dialog-actions" }, close));
  const modal = openModal(dialog, () => { modal.close(); onClose(); });
  close.addEventListener("click", () => { modal.close(); onClose(); });
  close.focus();
}

/** `/review`: changes waiting for this person's decision, newest first. Select several to
 *  approve them in one sign-off. */
export async function inboxPage(app: HTMLElement, navigate: Navigate): Promise<void> {
  const items: InboxItem[] = await changesetApi.inbox();
  const open = (i: InboxItem) => navigate(`/review/${encodeURIComponent(i.workbook)}/${encodeURIComponent(i.changeset)}`);
  const chosen = new Set<string>();
  const keyOf = (i: InboxItem) => `${i.workbook}/${i.changeset}`;
  const approveSelected = el("button", { class: "btn btn-primary", type: "button", disabled: true }, "Approve selected…");
  const selectAll = el("input", { type: "checkbox", "aria-label": "Select every change" }) as HTMLInputElement;
  const boxes: HTMLInputElement[] = [];
  const refresh = () => {
    approveSelected.disabled = chosen.size === 0;
    approveSelected.textContent = chosen.size ? `Approve ${chosen.size} selected…` : "Approve selected…";
    selectAll.checked = items.length > 0 && chosen.size === items.length;
    selectAll.indeterminate = chosen.size > 0 && chosen.size < items.length;
  };
  const sorted = items.sort((a, b) => b.created_at - a.created_at);
  const rows = sorted.map((i) => {
    const total = totalOf(i);
    const box = el("input", { type: "checkbox", class: "inbox-pick", "aria-label": `Select “${i.title}”` }) as HTMLInputElement;
    box.addEventListener("change", () => { if (box.checked) chosen.add(keyOf(i)); else chosen.delete(keyOf(i)); refresh(); });
    boxes.push(box);
    const link = el("a", { class: "inbox-row", href: `/review/${encodeURIComponent(i.workbook)}/${encodeURIComponent(i.changeset)}`, onclick: (e: MouseEvent) => { e.preventDefault(); open(i); } },
      agentTile(i.agent),
      el("span", { class: "inbox-title" }, el("strong", {}, i.title), el("span", { class: "muted" }, ` · ${i.agent}`)),
      el("span", { class: "mono muted inbox-where" }, i.effect.map((t) => t.table).join(", ")),
      diffstat(total), el("span", { class: "mono inbox-counts" }, counts(total)),
      i.taint?.length ? el("span", { class: "flag-taint inbox-flag", title: "The agent read text that could carry instructions" }, "Look closely")
        : i.approvals ? el("span", { class: "check-mark check-pass inbox-flag", title: "A rule asks several people to approve it" }, `${i.approvals} approved`) : el("span", { class: "inbox-flag" }),
      el("span", { class: "muted inbox-age" }, ago(i.created_at)));
    return { item: el("div", { class: "inbox-item", role: "listitem" }, box, link), link };
  });
  selectAll.addEventListener("change", () => {
    chosen.clear();
    boxes.forEach((b, k) => { b.checked = selectAll.checked; if (selectAll.checked) chosen.add(keyOf(sorted[k])); });
    refresh();
  });
  approveSelected.addEventListener("click", async () => {
    // Oldest first: the server applies them in the order they were proposed per workbook.
    const pick = sorted.filter((i) => chosen.has(keyOf(i))).sort((a, b) => a.created_at - b.created_at);
    if (!pick.length || !(await batchSignOff(pick))) return;
    try {
      const out = await withStepUp(() => changesetApi.approveBatch(pick.map((i) => ({ workbook: i.workbook, changeset: i.changeset }))));
      batchReport(out, new Map(pick.map((i) => [i.changeset, i.title])), () => void inboxPage(app, navigate));
    } catch (e) { toastError(e, page); }
  });
  const page = el("main", { class: "inbox", "aria-label": "Review" },
    el("header", { class: "inbox-head" },
      el("a", { class: "rv-back", href: "/", onclick: (e: MouseEvent) => { e.preventDefault(); navigate("/"); } }, icon("arrowLeft", 14), "Workbooks"),
      el("h1", {}, "Review"),
      el("p", { class: "muted" }, "Agents propose; nothing changes until a person signs off here.")),
    el("section", { "aria-label": "Needs your review" },
      el("div", { class: "inbox-toolbar" },
        rows.length ? el("label", { class: "inbox-select-all" }, selectAll, el("span", { class: "eyebrow" }, `Needs your review · ${items.length}`)) : el("h2", { class: "eyebrow" }, `Needs your review · ${items.length}`),
        rows.length ? approveSelected : null),
      rows.length ? el("div", { class: "inbox-list", role: "list" }, ...rows.map((r) => r.item))
        : el("div", { class: "inbox-empty" },
          el("p", {}, el("strong", {}, "Nothing is waiting for your review")),
          el("p", { class: "muted" }, "When a connected agent proposes a change, it appears here as a redline. To connect one, open a space's menu on the workbooks page and choose Agent connections."),
          el("button", { class: "btn", type: "button", onclick: () => navigate("/") }, "Go to workbooks"))));
  app.replaceChildren(page);
  let at = -1;
  const keys = (e: KeyboardEvent) => {
    if (!page.isConnected) { document.removeEventListener("keydown", keys); return; }
    if (!rows.length || e.metaKey || e.ctrlKey || (e.target as HTMLElement).closest("input, textarea, select, [role=dialog]")) return;
    if (e.key === "j" || e.key === "k") { at = Math.max(0, Math.min(rows.length - 1, at + (e.key === "j" ? 1 : -1))); rows[at].link.focus(); e.preventDefault(); }
    else if (e.key === "x" && at >= 0) { boxes[at].click(); e.preventDefault(); }
  };
  document.addEventListener("keydown", keys);
}
