// Review (backlog E4; docs/DESIGN.md "Redline and Ledger"). The reviewer's home: the inbox of
// changes agents proposed, and one page per changeset that draws the change like a
// proofreader's redline (added rows green with a "+" gutter, deleted rows struck through,
// changed cells with the new value highlighted and the old one struck above it). Deciding
// opens a sign-off sheet: one sentence saying exactly what will be applied, then the passkey
// when the person has one. An applied change shows its receipt stub.

import { withStepUp } from "./agents";
import { api, downloadFile, seg } from "./api";
import { checkLog } from "./logcheck";
import { readOnly } from "./roles";
import { features } from "./features";
import { changesetApi, mentionApi, moveText, showAmount, type BatchOutcome, type BatchResult, type ChangesetPolicy, type ChangesetView, type DecidedItem, type InboxItem, type RevertPlanView, type RunPlan, type SourceEvidence, type SourceWrite } from "./changesets";
import { checkLine } from "./controls";
import { needsFullReview, sampleBlocks, sampleSection } from "./sampling";
import { trustSection } from "./trust";
import { columnLetter, counted, personName, shortDay, shortStamp as stamp } from "./format";
import type { CellConflict, ExposureLine, MentionNotice, Premise, TableChange } from "./protocol";
import { brandMark, icon, type IconName } from "./icons";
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

function counts(t: { inserted: number; updated: number; deleted: number; created?: boolean }): string {
  const parts: string[] = [];
  if (t.created) parts.push("new table");
  if (t.inserted) parts.push(`+${t.inserted.toLocaleString()}`);
  if (t.updated) parts.push(`~${t.updated.toLocaleString()}`);
  if (t.deleted) parts.push(`−${t.deleted.toLocaleString()}`);
  return parts.join(" ") || "no rows";
}

/** Counts in words: "1 added · 3 changed". */
function countsWords(t: { inserted: number; updated: number; deleted: number; created?: boolean }): string {
  const parts: string[] = [];
  if (t.created) parts.push("new table");
  if (t.inserted) parts.push(`${t.inserted.toLocaleString()} added`);
  if (t.updated) parts.push(`${t.updated.toLocaleString()} changed`);
  if (t.deleted) parts.push(`${t.deleted.toLocaleString()} deleted`);
  return parts.join(" · ") || "no rows";
}

const rowsWord = (n: number) => `${n.toLocaleString()} row${n === 1 ? "" : "s"}`;
const listWords = (xs: string[]) => (xs.length <= 1 ? xs.join("") : `${xs.slice(0, -1).join(", ")} and ${xs[xs.length - 1]}`);

/** What one table's change does, as a clause: "adds 1 row to payments". */
function effectClause(t: { table: string; inserted: number; updated: number; deleted: number; created?: boolean; changed_columns?: string[] }): string {
  const bits: string[] = [];
  if (t.created) bits.push(`creates the table ${t.table}${t.inserted ? ` with ${rowsWord(t.inserted)}` : ""}`);
  else if (t.inserted) bits.push(`adds ${rowsWord(t.inserted)} to ${t.table}`);
  if (t.updated) {
    const cols = t.changed_columns ?? [];
    bits.push(`changes ${cols.length && cols.length <= 4 ? `${listWords(cols)} on ` : ""}${rowsWord(t.updated)} of ${t.table}`);
  }
  if (t.deleted) bits.push(`deletes ${rowsWord(t.deleted)} from ${t.table}`);
  return listWords(bits);
}

/** The change in one plain sentence, made from its counted effect (no model wrote it). */
export function effectSentence(tables: { table: string; inserted: number; updated: number; deleted: number; created?: boolean; changed_columns?: string[] }[]): string {
  const clauses = tables.map(effectClause).filter(Boolean);
  if (!clauses.length) return "Touches no table rows.";
  const s = clauses.join("; ");
  return `${s[0].toUpperCase()}${s.slice(1)}.`;
}

/** Numeric column types read right-aligned, like a ledger. */
const NUMERIC = /^(TINYINT|SMALLINT|INTEGER|BIGINT|HUGEINT|UTINYINT|USMALLINT|UINTEGER|UBIGINT|FLOAT|DOUBLE|REAL|DECIMAL|NUMERIC)/i;

function text(v: unknown): string {
  if (v === null || v === undefined) return "";
  return typeof v === "object" ? JSON.stringify(v) : String(v);
}

function ago(ms: number): string {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return shortDay(ms);
}

/** The redline of one table: every sampled row, marked by what happens to it. */
function redline(t: Effect): HTMLElement {
  const sampleCols = [t.sample_inserted[0], t.sample_updated_after[0], t.sample_deleted[0]].find(Boolean);
  // `columns` are "name: TYPE"; the sample rows are keyed by name.
  let cols = (t.columns.length ? t.columns.map((c) => c.split(": ")[0]) : Object.keys(sampleCols ?? {})).filter((c) => c !== "_rf_id" && c !== "_rf_ord");
  // On a narrow screen the columns a change sets come right after the first, so the change
  // itself is on screen without scrolling sideways.
  const set = (t.changed_columns ?? []).filter((c) => cols.includes(c) && c !== cols[0]);
  if (set.length && window.matchMedia("(max-width: 720px)").matches) cols = [cols[0], ...set, ...cols.slice(1).filter((c) => !set.includes(c))];
  const numeric = new Set(t.columns.filter((c) => NUMERIC.test(c.split(": ")[1] ?? "")).map((c) => c.split(": ")[0]));
  const num = (c: string) => (numeric.has(c) ? "rl-num" : undefined);
  const head = el("tr", {}, el("th", { class: "rl-gutter", scope: "col" }, el("span", { class: "sr-only" }, "Change")), ...cols.map((c) => el("th", { scope: "col", class: num(c) }, c)));
  const rows: HTMLElement[] = [];
  // Pair each changed row with its old values by row id (position only as a fallback).
  const byId = new Map(t.sample_updated_before.map((r) => [JSON.stringify(r._rf_id), r]));
  t.sample_updated_after.forEach((after, i) => {
    const before = byId.get(JSON.stringify(after._rf_id)) ?? t.sample_updated_before[i] ?? {};
    rows.push(el("tr", { class: "rl-mod" }, el("td", { class: "rl-gutter", "aria-label": "changed" }, "~"), ...cols.map((c) => {
      const changed = JSON.stringify(before[c]) !== JSON.stringify(after[c]);
      return changed
        ? el("td", { class: `rl-cell-mod${numeric.has(c) ? " rl-num" : ""}` }, el("del", { class: "rl-old" }, text(before[c])), el("ins", { class: "rl-new" }, text(after[c])))
        : el("td", { class: num(c) }, text(after[c]));
    })));
  });
  for (const r of t.sample_inserted) rows.push(el("tr", { class: "rl-add" }, el("td", { class: "rl-gutter", "aria-label": "added" }, "+"), ...cols.map((c) => el("td", { class: num(c) }, text(r[c])))));
  for (const r of t.sample_deleted) rows.push(el("tr", { class: "rl-del" }, el("td", { class: "rl-gutter", "aria-label": "deleted" }, "−"), ...cols.map((c) => el("td", { class: num(c) }, el("del", {}, text(r[c]))))));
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
    case "unknown": return `Approved, but whether it reached ${cs.writeback?.source ?? "its source"} is not known yet. It is never sent again automatically; the server asks the source and settles it within minutes.`;
    case "partly_reverted": return `Applied to ${tables}, then reverted where later work had not touched it. Proposed by ${who(cs)}.`;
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
      cs.revert_receipt ? el("dt", {}, "reverted") : null, cs.revert_receipt ? el("dd", { title: cs.revert_receipt.hash }, `#${cs.revert_receipt.seq} · ${cs.revert_receipt.hash.slice(0, 12)}…`) : null,
      el("dt", {}, "effect"), el("dd", { title: cs.digest }, `${cs.digest.slice(0, 12)}…`),
      el("dt", {}, "revision"), el("dd", {}, `${cs.base_revision} → ${cs.applied_revision ?? "?"}`),
      cs.writeback?.written ? el("dt", {}, "source") : null, cs.writeback?.written ? el("dd", { title: cs.writeback.written.table }, `${cs.writeback.kind && cs.writeback.kind !== "postgres" ? "commit" : "transaction"} ${cs.writeback.written.source_evidence?.commit_id ?? cs.writeback.written.transaction ?? "?"}`) : null,
      ...evidenceFacts(cs.writeback?.written?.source_evidence)),
    sourceCheck(cs.writeback?.written?.source_evidence),
    cs.writeback?.written ? el("p", { class: "receipt-note" }, `Written to ${cs.writeback.source ?? cs.writeback.written.table} first (${(cs.writeback.written.method ?? "").replace("_", " ")}): +${cs.writeback.written.inserted ?? 0} ~${cs.writeback.written.updated ?? 0} −${cs.writeback.written.deleted ?? 0}${cs.writeback.written.evidence ? `; evidence: ${cs.writeback.written.evidence}` : ""}.`) : null,
    guardsNote(cs.writeback?.written?.guards),
    cs.writeback?.reverted ? el("p", { class: "receipt-note" }, `Taken back at the source in transaction ${cs.writeback.reverted.transaction ?? "?"}.`) : null,
    cs.receipt ? null : el("p", { class: "receipt-note" }, "Evidence packs for this period include its receipt."),
    cs.receipt ? proofActions(cs) : null);
}

/** Download the receipt's proof (it is in a signed, witnessed log) and say what this browser
 *  checked of the log itself. */
function proofActions(cs: ChangesetView): HTMLElement {
  const status = el("p", { class: "receipt-note", role: "status" }, "Checking the receipt log…");
  const download = (which: "change" | "revert", seq: number) => el("button", { type: "button", class: "btn btn-small",
    onclick: async (e: Event) => {
      const b = e.currentTarget as HTMLButtonElement;
      b.disabled = true;
      try {
        await downloadFile(`/api/workbooks/${seg(cs.workbook)}/changesets/${seg(cs.changeset)}/receipt?which=${which}`, `alephgrid-receipt-${seq}.json`);
        toast("Proof downloaded: check it any time with alephgrid receipts verify-proof", "success");
      } catch (err) { toastError(err); } finally { b.disabled = false; }
    } }, which === "change" ? "Download proof" : "Download revert proof");
  checkLog().then((r) => {
    if (!r) { status.textContent = "The server publishes no checkpoint yet."; return; }
    status.textContent = r.text;
    status.classList.toggle("admin-warning", !r.ok);
  }).catch(() => { status.textContent = "The receipt log could not be checked from this browser."; });
  return el("div", { class: "receipt-proof" },
    el("p", { class: "receipt-note" }, "The proof shows this receipt is in the server's signed receipt log. Keep it: it checks offline, without this server."),
    el("div", { class: "receipt-proof-actions" },
      cs.receipt ? download("change", cs.receipt.seq) : null,
      cs.revert_receipt ? download("revert", cs.revert_receipt.seq) : null,
      cs.receipt ? verifyLink(cs.receipt.hash, "Copy verify link") : null,
      cs.revert_receipt ? verifyLink(cs.revert_receipt.hash, "Copy revert verify link") : null),
    status);
}

/** Copy the public receipt page's address (/verify/r/<hash>): anyone with it can check the
 *  receipt without signing in. It needs the receipt's full hash. */
function verifyLink(hash: string | undefined, label: string): HTMLElement {
  if (!hash || !/^[0-9a-f]{64}$/.test(hash)) {
    return el("p", { class: "receipt-note" }, "This page does not have the receipt's full hash, so it cannot make a verify link. Download the proof instead.");
  }
  const url = `${location.origin}/verify/r/${hash}`;
  return el("button", { type: "button", class: "btn btn-small", title: url,
    onclick: async () => {
      try { await navigator.clipboard.writeText(url); toast("Verify link copied. Anyone with it can check this receipt; it shows no names unless the space allows them.", "success"); }
      catch { window.prompt("Copy the verify link", url); }
    } }, label);
}

/** The source's own commit evidence as receipt facts: when it committed by the source's clock, and its log position. */
function evidenceFacts(e: SourceEvidence | undefined): HTMLElement[] {
  if (!e) return [];
  const out: HTMLElement[] = [];
  if (e.committed_at) out.push(el("dt", {}, "committed"), el("dd", { title: "By the source's clock" }, e.committed_at.replace("T", " ").replace(/\.\d+Z$/, " UTC")));
  if (e.log_position) out.push(el("dt", {}, "log position"), el("dd", { title: "The source's write-ahead log position right after the commit" }, e.log_position));
  out.push(el("dt", {}, "evidence"), el("dd", {}, e.evidence));
  return out;
}

/** How to check the commit at the source itself, apart from this ledger. */
function sourceCheck(e: SourceEvidence | undefined): HTMLElement | null {
  if (!e?.check) return null;
  return el("details", { class: "rv-sql" }, el("summary", {}, "Check it at the source"), el("p", { class: "mono check-detail" }, e.check));
}

/** What a write-back checked of the rows the change only read, in a sentence. */
function guardsNote(g: SourceWrite["guards"]): HTMLElement | null {
  if (!g) return null;
  const held = (g.reads_at_source ?? []).map((r) => `${r.rows.toLocaleString()} row${r.rows === 1 ? "" : "s"} of ${r.table}`);
  const copyOnly = (g.reads_in_copy_only ?? []).map((r) => `${r.table} (${r.why})`);
  const how = g.isolation === "serializable" ? "under serializable isolation" : "locked FOR SHARE";
  const parts = [held.length ? `The rows it was computed from were checked at the source, ${how}: ${held.join(", ")}.` : "It read no other rows of this source."];
  if (copyOnly.length) parts.push(`Checked only in this workbook's copy: ${copyOnly.join("; ")}.`);
  return el("p", { class: "receipt-note" }, parts.join(" "));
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
  const source = writesTo(cs);
  const promise = cs.writeback?.guarantee ? ` Guarantee: ${cs.writeback.guarantee}.` : "";
  const there = source ? ` This writes to ${source} on approval, before this workbook.${promise}` : "";
  if (left > 0) return `Approve ${what} to ${tables}, from revision ${cs.base_revision}, proposed by ${who(cs)}. It applies after ${left} more approval${left === 1 ? "" : "s"}.${there}`;
  return `Apply ${what} to ${tables}, from revision ${cs.base_revision}, proposed by ${who(cs)}.${there}`;
}

/** The source a pending change writes to on approval (a linked table with write-back on). */
function writesTo(cs: ChangesetView): string | null {
  return cs.state === "pending" && cs.writeback?.writes && cs.writeback.source ? cs.writeback.source : null;
}

/** Where the change goes: the source first (write-back), the workbook's copy only, or what
 *  was written there. */
function writebackSection(cs: ChangesetView): HTMLElement | null {
  const w = cs.writeback;
  if (!w?.note) return null;
  const loud = writesTo(cs) !== null || w.written?.status === "unreconciled";
  return el("section", { class: loud ? "rv-margin-note" : "", role: loud ? "note" : undefined, "aria-label": "Source" },
    el("p", { class: "eyebrow" }, w.written ? "Written to the source" : w.writes ? "Writes to the source" : "Linked table"),
    el("p", {}, w.note),
    writesTo(cs) ? el("p", { class: "muted check-detail" }, "Each row is written only if it is still as this preview saw it; if any moved, nothing is written there or here and the change goes stale. What that holds to depends on the source, as the guarantee above says.") : null);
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

/** A fraction as a percent: 0.183 → "18%", 0.021 → "2.1%". */
function pct(x: number): string {
  const p = Math.abs(x) * 100;
  return `${p >= 10 ? p.toFixed(0) : p.toFixed(1)}%`;
}

/** What moved a premise's tables: the changeset (a link to its review) or the edit. */
function changeLine(ch: TableChange, workbook: string, navigate: Navigate): HTMLElement {
  const who = ch.actor ? ` by ${ch.actor.startsWith("policy:") ? "an automatic rule" : personName(ch.actor)}` : "";
  const what = ch.changeset
    ? el("a", { href: `/review/${encodeURIComponent(workbook)}/${encodeURIComponent(ch.changeset)}`, onclick: (e: MouseEvent) => { e.preventDefault(); navigate(`/review/${encodeURIComponent(workbook)}/${encodeURIComponent(ch.changeset!)}`); } },
      `changeset “${ch.title ?? ch.changeset}”`)
    : el("span", {}, ch.op.replace(/_/g, " "));
  return el("li", { class: "premise-change muted" }, "changed by ", what, ` to ${ch.table} at revision ${ch.revision}${who}${ch.at_ms ? `, ${stamp(ch.at_ms)}` : ""}`);
}

/** A premise's verdict: shape and words, not color alone. */
function premiseMark(p: Premise): HTMLElement {
  const c = p.check;
  if (!c) return el("span", { class: "check-mark" }, "not checked yet");
  if (c.status === "holds") return el("span", { class: "check-mark check-pass" }, "✓ holds");
  if (c.status === "moved") return el("span", { class: "check-mark check-fail" }, "✗ moved");
  return el("span", { class: "check-mark check-fail" }, "? not checked");
}

/** Premises that no longer hold (moved, or could not be checked). */
function movedPremises(cs: ChangesetView): Premise[] {
  return (cs.premises ?? []).filter((p) => p.check && p.check.status !== "holds");
}

/** "Evidence this change relied on": every read of the agent's run, then and now. */
function evidenceSection(cs: ChangesetView, navigate: Navigate): HTMLElement | null {
  const list = cs.premises ?? [];
  if (!list.length) return null;
  const moved = movedPremises(cs);
  const rows = list.map((p) => {
    const tables = p.tables.map((t) => t.table).join(", ");
    const then = `${p.tool.replace(/_/g, " ")} read ${p.rows.toLocaleString()} row${p.rows === 1 ? "" : "s"}${tables ? ` of ${tables}` : ""} at revision ${p.revision}`
      + (p.tolerance ? `; it holds within ${pct(p.tolerance)}` : "") + (p.coarse ? "; pinned by its tables only (more rows matched than were kept)" : "");
    const c = p.check;
    return el("li", { class: "check-line" }, premiseMark(p),
      el("div", { class: "premise-body" },
        el("code", { class: "premise-what mono", title: p.what }, p.what.length > 160 ? `${p.what.slice(0, 160)}…` : p.what),
        el("p", { class: "muted check-detail" }, then),
        c ? el("p", { class: "check-detail" }, `Now (revision ${c.revision}): ${c.reason}${c.change !== undefined && c.change !== null && Number.isFinite(c.change) ? ` (${c.change >= 0 ? "up" : "down"} ${pct(c.change)})` : ""}.`) : null,
        c?.changes.length ? el("ul", { class: "premise-changes" }, ...c.changes.map((ch) => changeLine(ch, cs.workbook, navigate))) : null));
  });
  return el("section", { class: moved.length && cs.state === "pending" ? "rv-margin-note" : "", "aria-label": "Evidence this change relied on" },
    el("p", { class: "eyebrow" }, `Evidence this change relied on · ${moved.length ? `${moved.length} of ${list.length} moved` : `${list.length} read${list.length === 1 ? "" : "s"}`}`),
    el("ul", { class: "check-list" }, ...rows),
    moved.length && cs.state === "pending" ? el("p", {}, "The data the agent read moved since it read it. Approving makes this change stale and writes nothing; request changes so the agent reads again.") : null,
    cs.premises_digest ? el("p", { class: "muted mono check-detail", title: cs.premises_digest }, `evidence ${cs.premises_digest.slice(0, 12)}…`) : null);
}

/** What the agent read (read proof): the commitment, what it covered, rows the change touches
 *  that no read returned, and the rows it cited; the leaves and row ids one click away. */
function readsSection(cs: ChangesetView): HTMLElement | null {
  const r = cs.reads;
  if (!r) return null;
  const unread = r.unread.reduce((n, u) => n + u.rows, 0);
  const pending = cs.state === "pending";
  const covered = r.tables.map((t) => el("li", { class: "check-line" },
    el("span", { class: "check-mark" }, t.whole ? "whole" : t.rows.toLocaleString()),
    el("span", {}, t.whole ? `${t.table}: a read counted the table whole (a query that could not be narrowed to rows)` : `${t.table}: ${t.rows.toLocaleString()} row${t.rows === 1 ? "" : "s"} read`)));
  const proof = el("details", { class: "rv-sql" }, el("summary", {}, "The proof"));
  proof.addEventListener("toggle", async () => {
    if (!proof.open || proof.dataset.loaded) return;
    proof.dataset.loaded = "1";
    try {
      const p = await changesetApi.reads(cs.workbook, cs.changeset);
      proof.append(
        el("p", { class: `check-detail ${p.verified ? "" : "check-fail"}` }, p.verified ? "The root recomputes from the leaves below." : (p.note ?? "The root does not recompute from the leaves.")),
        el("p", { class: "muted check-detail" }, p.method ?? ""),
        el("ol", { class: "check-list mono" }, ...(p.leaves ?? []).map((l) => el("li", { class: "check-detail" },
          `#${l.seq} ${l.tool} at revision ${l.revision} · leaf ${l.leaf_hash.slice(0, 12)}… · `,
          l.tables.map((t) => `${t.table} ${t.coverage === "table" ? "whole" : `${t.rows} rows${t.ids ? ` (${t.ids.slice(0, 12).join(", ")}${t.ids.length > 12 ? ", …" : ""})` : ""}`}`).join("; ")))));
    } catch (e) { toastError(e, proof); }
  });
  return el("section", { class: unread && pending ? "rv-margin-note" : "", "aria-label": "What the agent read" },
    el("p", { class: "eyebrow" }, `What the agent read · ${r.reads} read${r.reads === 1 ? "" : "s"}${unread ? ` · ${unread.toLocaleString()} changed row${unread === 1 ? "" : "s"} never read` : ""}`),
    covered.length ? el("ul", { class: "check-list" }, ...covered) : el("p", { class: "muted" }, "The agent read nothing in this workbook during its run."),
    unread ? el("p", {}, `This change updates or deletes rows its agent never read: `, r.unread.map((u) => `${u.rows.toLocaleString()} of ${u.table} (ids ${u.ids.slice(0, 8).join(", ")}${u.rows > u.ids.length ? ", …" : ""})`).join("; "), ".") : null,
    r.because.length ? el("p", { class: "check-detail" }, "It cites: ", r.because.map((b) => `${b.table} ${b.ids.slice(0, 10).join(", ")}${b.ids.length > 10 ? ", …" : ""}`).join("; "), r.because.some((b) => b.unread.length) ? " (some never read)" : " (every one read)") : null,
    el("p", { class: "muted mono check-detail", title: r.root }, `read root ${r.root.slice(0, 12)}…${r.dropped ? ` · ${r.dropped} older reads left out` : ""}`),
    proof);
}

/** The key figures this change moves, as a strip above the redline. */
function movesStrip(cs: ChangesetView): HTMLElement | null {
  const list = cs.figures ?? [];
  if (!list.length) return null;
  return el("div", { class: "fig-moves", role: "list", "aria-label": "Key figures this change moves" }, ...list.map((f) => {
    const d = f.after !== undefined && f.before !== undefined ? f.after - f.before : null;
    return el("div", { class: `fig-move${d === null ? " fig-none" : d > 0 ? " fig-up" : d < 0 ? " fig-down" : ""}`, role: "listitem" },
      el("span", { class: "fig-delta mono" }, d === null ? "—" : d === 0 ? "no move" : showAmount(f.unit, d, true)),
      el("span", { class: "fig-name" }, f.name),
      el("span", { class: "muted mono fig-range" }, d === null ? (f.error ?? "not computed") : `${showAmount(f.unit, f.before!)} → ${showAmount(f.unit, f.after!)}`));
  }));
}

/** A budget window in words. */
function windowText(days: number): string {
  return days === 1 ? "a day" : days === 7 ? "a week" : days === 30 ? "30 days" : `${days} days`;
}

/** One exposure budget line: what the change uses of it. */
function exposureLine(l: ExposureLine, applied: boolean): HTMLElement {
  const share = l.limit > 0 ? Math.min(1, l.used_after / l.limit) : 0;
  const bar = el("span", { class: "usage-bar", "aria-hidden": "true" }, el("span", { class: `usage-fill${l.over ? " usage-full" : ""}`, style: { width: `${Math.round(share * 100)}%` } }));
  const words = l.error ?? `${applied ? "Used" : "Uses"} ${showAmount(l.unit, l.amount ?? 0)}${l.key ? ` for ${l.key}` : ""} of ${showAmount(l.unit, l.limit)} per ${windowText(l.window_days)}: `
    + `${showAmount(l.unit, l.used_before)} used by the agent's other changes, ${showAmount(l.unit, l.used_after)} with this one.`;
  return el("li", { class: "check-line" },
    el("span", { class: `check-mark ${l.over ? "check-fail" : "check-pass"}` }, l.over ? "✗ past budget" : "✓ within"),
    el("div", {}, el("strong", {}, l.name), el("p", { class: "muted check-detail" }, words), el("span", { class: "usage-line" }, bar, `${Math.round(share * 100)}% of the budget`)));
}

/** The agent's exposure budgets this change counts against. */
function exposureSection(cs: ChangesetView): HTMLElement | null {
  const list = cs.exposure ?? [];
  if (!list.length) return null;
  const over = list.filter((l) => l.over);
  const pending = cs.state === "pending";
  return el("section", { class: over.length && pending ? "rv-margin-note" : "", "aria-label": "Exposure budgets" },
    el("p", { class: "eyebrow" }, `Exposure · ${over.length ? `${over.length} past budget` : "within budget"}`),
    el("ul", { class: "check-list" }, ...list.map((l) => exposureLine(l, cs.state === "applied"))),
    over.length && pending ? el("p", {}, "It cannot be approved while it is past a budget: reject it, or ask a space owner to change the budget.") : null);
}

/** An approval or revert in flight: running now, or its outcome unknown (never resent; the reconciler settles it). */
function inFlightSection(cs: ChangesetView): HTMLElement | null {
  const f = cs.in_flight;
  if (!f && cs.state !== "unknown") return null;
  const what = (f?.kind ?? "apply") === "revert" ? "A revert" : "An approval";
  const since = f?.since ? ` (started ${stamp(f.since)}${f.by ? ` by ${personName(f.by)}` : ""})` : "";
  const unknown = cs.state === "unknown" || f?.status === "unknown";
  return el("section", { class: "rv-margin-note", role: "status", "aria-label": "Outcome" },
    el("p", { class: "eyebrow" }, unknown ? "Outcome unknown" : "Being applied"),
    el("p", {}, unknown
      ? `${what} of this change${since} ended without a known result${f?.source ? `: the connection to ${f.source} was lost while it committed${f.transaction ? ` transaction ${f.transaction}` : ""}` : ""}. It is never sent again automatically. The server asks ${f?.source ? "the source" : "this workbook"} and settles it within minutes; this page updates then.`
      : `${what} of this change is running${since}. Approving or reverting waits until it ends.`),
    f?.detail ? el("p", { class: "muted check-detail" }, f.detail) : null);
}

/** Why Approve is off, or null. */
function approveBlocked(cs: ChangesetView): string | null {
  if (cs.in_flight) return cs.in_flight.status === "unknown" ? "The outcome of an earlier approval is not known yet" : "An approval of this change is running";
  if ((cs.checks ?? []).some((c) => !c.ok)) return "A tie-out check fails with this change";
  if ((cs.exposure ?? []).some((l) => l.over)) return "This change is past one of its agent's exposure budgets";
  if (movedPremises(cs).length) return "The evidence this change relied on moved";
  return null;
}

/** The sign-off sheet: read the sentence, then sign (the passkey prompt follows when needed).
 *  `fullReview`: the sampled check asks the approver to confirm they checked every row. */
function signOff(cs: ChangesetView, fullReview = false): Promise<boolean> {
  return new Promise((resolve) => {
    const sign = el("button", { class: "btn btn-primary", type: "button", disabled: fullReview }, "Sign and apply");
    const cancel = el("button", { class: "btn", type: "button" }, "Cancel");
    const checks = cs.checks ?? [];
    const ev = cs.sample?.evaluation;
    const attest = el("input", { type: "checkbox" }) as HTMLInputElement;
    attest.addEventListener("change", () => { sign.disabled = !attest.checked; });
    const dialog = el("div", { class: "dialog signoff", "aria-label": "Sign off this change" },
      el("p", { class: "eyebrow" }, "Sign-off"),
      el("p", { class: "signoff-sentence" }, sentence(cs)),
      el("dl", { class: "rv-facts mono" },
        ...cs.samples.flatMap((t) => [el("dt", {}, t.table), el("dd", {}, counts(t))]),
        checks.length ? el("dt", {}, "checks") : null, checks.length ? el("dd", {}, `${checks.filter((c) => c.ok).length} of ${checks.length} pass`) : null,
        ...(cs.figures ?? []).filter((f) => f.before !== undefined && f.after !== undefined).flatMap((f) => [el("dt", {}, f.name), el("dd", {}, showAmount(f.unit, f.after! - f.before!, true))]),
        cs.premises?.length ? el("dt", {}, "evidence") : null, cs.premises?.length ? el("dd", {}, `${cs.premises.length} read${cs.premises.length === 1 ? "" : "s"}, checked again as it applies`) : null,
        writesTo(cs) ? el("dt", {}, "writes to") : null, writesTo(cs) ? el("dd", {}, writesTo(cs)) : null,
        ev ? el("dt", {}, "sample") : null, ev ? el("dd", {}, `${ev.wrong} of ${ev.sampled} wrong · bound ${(ev.upper * 100).toFixed(2)}%`) : null,
        el("dt", {}, "effect"), el("dd", { title: cs.digest }, `${cs.digest.slice(0, 12)}…`)),
      fullReview ? el("label", { class: "pick-item rv-margin-note" }, attest, "The sample alone does not support approval. I checked every row of this change, not only the sample.") : null,
      el("p", { class: "muted" }, "Your decision is recorded in the receipt ledger with your name. If you have a passkey, your browser asks for it next."),
      el("div", { class: "dialog-actions" }, cancel, sign));
    const modal = openModal(dialog, () => { modal.close(); resolve(false); });
    sign.addEventListener("click", () => { modal.close(); resolve(true); });
    cancel.addEventListener("click", () => { modal.close(); resolve(false); });
    sign.focus();
  });
}

/** A conflict's kind in words (whole-row conflicts have no column). */
function conflictWords(c: CellConflict): string {
  switch (c.kind) {
    case "deleted": return "row deleted since";
    case "back": return "the row it deleted is back";
    case "place_taken": return "another row took its place";
    case "at_source": return "changed at the source since";
    default: return "changed since";
  }
}

/** The three-way revert sheet: later work touched some rows this change wrote. Lists the
 *  conflicts per cell (before the change, what it wrote, what is there now) and offers to take
 *  back only the untouched rows; the conflicts stay for a person. */
function revertPlanDialog(cs: ChangesetView, view: RevertPlanView): Promise<boolean> {
  const p = view.plan;
  return new Promise((resolve) => {
    const go = el("button", { class: "btn btn-primary", type: "button", disabled: p.untouched === 0 }, p.untouched ? `Revert the ${p.untouched.toLocaleString()} untouched row${p.untouched === 1 ? "" : "s"}` : "Nothing can be reverted");
    const cancel = el("button", { class: "btn", type: "button" }, "Cancel");
    const head = el("tr", {}, ...["Row", "Column", "Before the change", "The change wrote", "Now"].map((h) => el("th", { scope: "col" }, h)));
    const rows = p.conflicts.map((c) => el("tr", { class: c.column ? "rl-mod" : "rl-del" },
      el("td", { class: "mono" }, c.key ?? `#${c.row}`),
      el("td", { class: "mono" }, c.column ?? conflictWords(c)),
      el("td", {}, c.column ? text(c.before) : ""),
      el("td", {}, c.column ? el("del", { class: "rl-old" }, text(c.wrote)) : ""),
      el("td", { class: c.column ? "rl-cell-mod" : "" }, c.column ? el("ins", { class: "rl-new" }, text(c.now)) : conflictWords(c))));
    const dialog = el("div", { class: "dialog wide signoff", "aria-label": "Revert where untouched" },
      el("p", { class: "eyebrow" }, "Revert · three-way"),
      el("p", { class: "signoff-sentence" }, `Later work changed ${p.conflicts_total.toLocaleString()} cell${p.conflicts_total === 1 ? "" : "s"} in ${p.conflicted.toLocaleString()} of the ${p.rows.toLocaleString()} rows “${cs.title}” wrote${view.source ? `, here or at ${view.source}` : ""}.`),
      el("p", {}, `Reverting the untouched rows takes back ${p.untouched.toLocaleString()} row${p.untouched === 1 ? "" : "s"}${view.source ? ` at ${view.source} first, then here` : ""}. The rows below stay exactly as they are now, for a person to settle; nothing anyone wrote later is lost.`),
      el("div", { class: "rl" }, el("table", { class: "rl-table", "aria-label": "Conflicts per cell" }, el("thead", {}, head), el("tbody", {}, ...rows))),
      p.conflicts_total > p.conflicts.length ? el("p", { class: "muted rl-more" }, `Showing ${p.conflicts.length.toLocaleString()} of ${p.conflicts_total.toLocaleString()} conflicts.`) : null,
      el("p", { class: "muted mono check-detail", title: p.digest }, `plan ${p.digest.slice(0, 12)}… · if anything moves before you confirm, nothing is reverted and the plan is shown again`),
      el("div", { class: "dialog-actions" }, cancel, go));
    const modal = openModal(dialog, () => { modal.close(); resolve(false); });
    go.addEventListener("click", () => { modal.close(); resolve(true); });
    cancel.addEventListener("click", () => { modal.close(); resolve(false); });
    cancel.focus();
  });
}

/** "Revert this agent run…": every applied change of the run, newest first, as one reviewed
 *  operation that stops at the first conflict. */
async function runRevertDialog(cs: ChangesetView, navigate: Navigate): Promise<void> {
  const connection = cs.proposer.replace(/^agent:/, "");
  let plan: RunPlan;
  try { plan = await changesetApi.runPlan(connection, cs.run!); } catch (e) { toastError(e); return; }
  if (!plan.items.length) { toast("Nothing of this run is applied any more.", "info"); return; }
  const ok = await new Promise<boolean>((resolve) => {
    const blocked = plan.items.findIndex((i) => i.conflicts > 0 || !!i.refusal);
    const go = el("button", { class: "btn btn-primary", type: "button" }, `Revert ${plan.items.length} change${plan.items.length === 1 ? "" : "s"}, newest first`);
    const cancel = el("button", { class: "btn", type: "button" }, "Cancel");
    const dialog = el("div", { class: "dialog wide signoff", "aria-label": "Revert this agent run" },
      el("p", { class: "eyebrow" }, `Revert run · ${plan.agent ?? connection}`),
      el("p", { class: "signoff-sentence" }, `Take back the ${plan.items.length} applied change${plan.items.length === 1 ? "" : "s"} of run ${plan.run}, newest first, each as its own reviewed revert with its own receipt.`),
      el("ol", { class: "batch-list" }, ...plan.items.map((i) => el("li", {},
        el("strong", {}, i.title), el("span", { class: "muted mono" }, ` · ${i.tables.join(", ")}${i.decided_at ? ` · applied ${stamp(i.decided_at)}` : ""}`),
        i.source ? el("span", { class: "flag-taint" }, ` writes to ${i.source}`) : null,
        i.refusal ? el("span", { class: "check-mark check-fail" }, ` ✗ ${i.refusal}`)
          : i.conflicts ? el("span", { class: "check-mark check-fail" }, ` ✗ ${i.conflicts} row${i.conflicts === 1 ? "" : "s"} touched since`) : el("span", { class: "check-mark check-pass" }, " ✓ untouched")))),
      blocked >= 0 ? el("p", { class: "rv-margin-note" }, `“${plan.items[blocked].title}” cannot be taken back cleanly. The run revert stops there; revert that change on its own page (where its untouched rows can still be reverted), then the older ones.`) : null,
      el("p", { class: "muted" }, "It stops at the first change that cannot be taken back cleanly and says which; the older ones stay applied."),
      el("div", { class: "dialog-actions" }, cancel, go));
    const modal = openModal(dialog, () => { modal.close(); resolve(false); });
    go.addEventListener("click", () => { modal.close(); resolve(true); });
    cancel.addEventListener("click", () => { modal.close(); resolve(false); });
    cancel.focus();
  });
  if (!ok) return;
  try {
    const out = await withStepUp(() => changesetApi.revertRun(connection, plan.run, plan.digest));
    const done = out.results.filter((r) => r.state === "reverted").length;
    const report = el("div", { class: "dialog wide", "aria-label": "Run revert" },
      el("h2", {}, out.stopped ? "Stopped before the end" : `Reverted ${done} change${done === 1 ? "" : "s"}`),
      out.stopped ? el("p", { class: "rv-margin-note" }, `It stopped at “${out.stopped.title ?? out.stopped.changeset}”: ${out.stopped.reason}`) : null,
      el("ul", { class: "check-list" }, ...out.results.map((r) => el("li", { class: "check-line" },
        el("span", { class: `check-mark ${r.state === "reverted" ? "check-pass" : r.state === "not_reverted" ? "" : "check-fail"}` }, r.state === "reverted" ? "✓ reverted" : r.state === "not_reverted" ? "not reverted" : `✗ ${r.state}`),
        el("a", { href: `/review/${encodeURIComponent(r.workbook)}/${encodeURIComponent(r.changeset)}`, onclick: (e: MouseEvent) => { e.preventDefault(); modal.close(); navigate(`/review/${encodeURIComponent(r.workbook)}/${encodeURIComponent(r.changeset)}`); } }, r.title ?? r.changeset),
        r.receipt ? el("span", { class: "muted mono" }, ` · receipt #${r.receipt.seq}`) : null))),
      out.receipt ? el("p", { class: "muted" }, `The run revert itself is receipt #${out.receipt.seq}.`) : null,
      el("div", { class: "dialog-actions" }, el("button", { class: "btn btn-primary", type: "button", onclick: () => modal.close() }, "Done")));
    const modal = openModal(report, () => modal.close());
  } catch (e) { toastError(e); }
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
      if (cs.state === "unknown") toast("Outcome unknown: the connection to the source was lost while it committed. Nothing is sent again; the server settles it within minutes.", "info", 8000);
      else toast(cs.state === "stale" ? "The data moved since the preview; nothing was written" : cs.state === "pending" && cs.note ? cs.note : done, cs.state === "stale" ? "info" : "success");
      // The approval rule and approvals so far (and what is in flight) come with the full view.
      if (cs.state === "pending" || cs.state === "unknown") cs = await changesetApi.get(workbook, id);
      draw();
    } catch (e) { toastError(e, page); }
  };
  const failing = () => (cs.checks ?? []).filter((c) => !c.ok);
  const approve = async () => {
    if (cs.state !== "pending") return;
    const blocked = approveBlocked(cs);
    if (blocked) { toast(`${blocked}; it cannot be approved. Request changes instead.`, "info"); return; }
    if (cs.policy?.rule?.action === "block") { toast(`The rule “${cs.policy.rule.name}” refuses this change; reject it instead.`, "info"); return; }
    const sampled = sampleBlocks(cs);
    if (sampled) { toast(sampled, "info"); return; }
    const full = needsFullReview(cs);
    if (await signOff(cs, full)) await decide(() => changesetApi.decideSigned(workbook, id, true, undefined, full), "Applied and signed");
  };
  const requestChanges = async () => {
    if (cs.state !== "pending" && cs.state !== "stale") return;
    const v = await formDialog("Request changes", [{ name: "comment", label: "What should the agent change?", type: "textarea" }], "Send to the agent", async (vals) => (vals.comment.trim() ? null : "Say what to change, so the agent can revise it"));
    if (v) await decide(() => changesetApi.decideSigned(workbook, id, false, v.comment.trim()), "Sent back to the agent with your comment");
  };
  // Revert by three-way merge: when later work touched rows this change wrote, offer to take
  // back the untouched rows and list the conflicts per cell, instead of refusing outright.
  const revert = async () => {
    if (cs.state !== "applied") return;
    let view: RevertPlanView;
    try { view = await changesetApi.revertPlan(workbook, id); } catch (e) { toastError(e, page); return; }
    if (!view.plan.conflicts_total) { await decide(() => changesetApi.revert(workbook, id), "Reverted"); return; }
    if (await revertPlanDialog(cs, view)) await decide(() => changesetApi.revert(workbook, id, view.plan.digest), "Reverted the untouched rows; the conflicts stay as they are");
  };
  // Folds a reviewer opened stay open across redraws.
  const opened = new Set<string>();
  type Mark = "ok" | "warn" | "info";
  /** One control as a one-line row that opens to its detail. A warning starts open. */
  const fold = (id: string, mark: Mark, label: string, summary: string, body: HTMLElement | null): HTMLElement | null => {
    if (!body) return null;
    const d = el("details", { class: `rv-fold rv-fold-${mark}`, "data-fold": id },
      el("summary", {},
        el("span", { class: "rv-fold-mark", "aria-hidden": "true" }, mark === "ok" ? "✓" : mark === "warn" ? "!" : ""),
        el("span", { class: "rv-fold-label" }, label),
        el("span", { class: "rv-fold-sum" }, summary)),
      body);
    d.open = mark === "warn" || opened.has(id);
    d.addEventListener("toggle", () => { if (d.open) opened.add(id); else opened.delete(id); });
    return d;
  };
  const draw = () => {
    const t = cs.samples[current];
    const pending = cs.state === "pending";
    const tables = el("nav", { class: "rv-tables", "aria-label": "Tables this change touches" },
      ...cs.samples.map((s, i) => el("button", { class: `rv-table${i === current ? " active" : ""}`, type: "button", "aria-current": i === current ? "true" : "false",
        onclick: () => { current = i; draw(); } }, el("span", { class: "mono rv-table-name" }, s.table), el("span", { class: "rv-counts" }, countsWords(s)))));

    // What each control says, in a few words: the chips under the title and the folds beside the redline.
    const checks = cs.checks ?? [];
    const failed = failing().length;
    const moved = movedPremises(cs).length;
    const reads = cs.premises?.length ?? 0;
    const unread = cs.reads ? cs.reads.unread.reduce((n, u) => n + u.rows, 0) : 0;
    const over = (cs.exposure ?? []).filter((l) => l.over).length;
    const rule = cs.policy?.rule;
    const approvalWords = !cs.policy ? "" : !rule ? "one person decides"
      : rule.action === "require" ? `${cs.policy.approvals.length} of ${cs.policy.needed} approvals`
      : rule.action === "block" ? "refused by a rule" : "approved by a rule";
    const record = cs.trust?.proposer ?? [];
    const unproven = record.filter((r) => !r.established).length;
    const controls: { id: string; mark: Mark; label: string; summary: string; body: HTMLElement | null }[] = [
      { id: "approval", mark: rule?.action === "block" ? "warn" : "info", label: "Approval", summary: approvalWords, body: pending ? policySection(cs) : null },
      { id: "checks", mark: failed ? "warn" : "ok", label: "Checks", summary: failed ? `${failed} of ${checks.length} fail` : `${checks.length} of ${checks.length} pass`,
        body: checks.length ? el("section", { "aria-label": "Tie-out checks" },
          el("ul", { class: "check-list" }, ...checks.map(checkLine)),
          failed && pending ? el("p", {}, "It cannot be approved while a check fails. Request changes so the agent revises it.") : null) : null },
      { id: "exposure", mark: over ? "warn" : "ok", label: "Budgets", summary: over ? `${over} past budget` : "within budget", body: exposureSection(cs) },
      { id: "evidence", mark: moved ? "warn" : "ok", label: "Evidence", summary: moved ? `${moved} of ${reads} moved since it was read` : `${reads} read${reads === 1 ? "" : "s"}, still as the agent saw ${reads === 1 ? "it" : "them"}`, body: evidenceSection(cs, navigate) },
      { id: "reads", mark: unread && pending ? "warn" : unread ? "info" : "ok", label: "Rows read", summary: unread ? `${rowsWord(unread)} changed without being read` : "the agent read what it changes", body: readsSection(cs) },
      { id: "record", mark: "info", label: "Track record", summary: !record.length ? "" : unproven === record.length ? "new on these columns" : unproven ? "partly new on these columns" : "established on these columns", body: trustSection(cs.trust, who(cs)) },
      { id: "proof", mark: "info", label: "Proof", summary: "the operation and its fingerprints",
        body: el("section", { "aria-label": "Proof" },
          el("dl", { class: "rv-facts mono" },
            el("dt", {}, "changeset"), el("dd", {}, cs.changeset),
            el("dt", {}, "effect"), el("dd", { title: cs.digest }, `${cs.digest.slice(0, 12)}…`),
            el("dt", {}, "base"), el("dd", {}, `revision ${cs.base_revision}`)),
          cs.op.sql ? el("pre", { class: "mono rv-op" }, cs.op.sql) : null) },
    ];
    const live = controls.filter((c) => c.body);
    const openFold = (id: string) => {
      const d = page.querySelector<HTMLDetailsElement>(`details[data-fold="${id}"]`);
      if (!d) return;
      d.open = true;
      d.scrollIntoView({ block: "nearest", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
      d.querySelector<HTMLElement>("summary")?.focus();
    };
    // Under the title: how it is approved, then only what needs a look; one calm line when nothing does.
    const chip = (c: { id: string; mark: Mark }, words: string) => el("button", { type: "button", role: "listitem", class: `rv-chip rv-chip-${c.mark}`, onclick: () => openFold(c.id), title: "Show the detail" },
      c.mark === "info" ? null : el("span", { class: "rv-fold-mark", "aria-hidden": "true" }, c.mark === "ok" ? "✓" : "!"), el("span", {}, words));
    const warns = live.filter((c) => c.mark === "warn");
    const fine = live.filter((c) => c.mark === "ok");
    const approval = live.find((c) => c.id === "approval" && c.mark !== "warn");
    const chips = el("div", { class: "rv-chips", role: "list", "aria-label": "Controls at a glance" },
      approval ? chip(approval, `Needs ${approval.summary.replace(/^(\d+) of (\d+) approvals$/, (_m, have, need) => (have === "0" ? `${need} approvals` : `${Number(need) - Number(have)} more approval${Number(need) - Number(have) === 1 ? "" : "s"}`)).replace("one person decides", "one approval")}`) : null,
      ...warns.map((c) => chip(c, `${c.label}: ${c.summary}`)),
      !warns.length && fine.length ? el("span", { role: "listitem", class: "rv-chip rv-chip-ok rv-chip-static" }, el("span", { class: "rv-fold-mark", "aria-hidden": "true" }, "✓"),
        el("span", {}, `${listWords(fine.map((c, i) => (i ? c.label.toLowerCase() : c.label)))} in order`)) : null);

    // What needs a person's eye before deciding, in words; nothing here when all is in order.
    const notes: (HTMLElement | null)[] = [
      cs.reason ? el("p", {}, cs.reason) : null,
      cs.taint.length ? el("p", {}, "While preparing this, the agent read text that could carry instructions to it: ", cs.taint.join("; "), ". Read the rows closely.") : null,
      rule?.action === "block" && pending ? el("p", {}, `The rule “${rule.name}” refuses this change. It cannot be approved.`) : null,
    ];
    const attention = notes.some(Boolean) ? el("section", { class: "rv-attention", role: "note", "aria-label": "Look closely" }, el("p", { class: "eyebrow" }, "Look closely"), ...notes) : null;

    const side = el("aside", { class: "rv-side", "aria-label": "About this change" },
      inFlightSection(cs),
      receiptCard(cs),
      writebackSection(cs),
      cs.rationale ? el("section", {}, el("p", { class: "eyebrow" }, "Why, in the agent's words"), el("blockquote", { class: "rv-rationale" }, cs.rationale)) : null,
      el("div", { class: "rv-folds" }, ...live.map((c) => fold(c.id, c.mark, c.label, c.summary, c.body))),
      keyHints());
    page.replaceChildren(
      el("header", { class: "rv-head" },
        el("a", { class: "rv-back", href: "/review", onclick: (e: MouseEvent) => { e.preventDefault(); navigate("/review"); } }, icon("arrowLeft", 14), "Review"),
        el("p", { class: "rv-meta" }, agentTile(cs.proposer_name ?? cs.proposer), el("span", {}, `proposed by ${who(cs)}`), cs.author_names?.length ? el("span", {}, `typed in part by ${cs.author_names.join(", ")}`) : null, el("span", { class: "rv-when" }, stamp(cs.created_at)),
          el("span", { class: `state-chip state-${cs.state}` }, cs.state === "unknown" ? "outcome unknown" : cs.state.replace("_", " "))),
        el("h1", { class: "rv-title" }, cs.title),
        el("p", { class: "rv-lede" }, effectSentence(cs.samples)),
        chips),
      // One table: its name and counts sit above the redline instead of in a column of their own.
      el("div", { class: `rv-body${cs.samples.length > 1 ? "" : " single"}` }, cs.samples.length > 1 ? tables : null,
        el("section", { class: "rv-diff", "aria-label": "The change" },
          attention,
          movesStrip(cs),
          t && cs.samples.length === 1 ? el("p", { class: "rv-caption" }, el("span", { class: "mono" }, t.table), el("span", { class: "muted" }, countsWords(t))) : null,
          t ? redline(t) : el("p", { class: "muted" }, "This change touches no table rows."),
          sampleSection(cs, !viewOnly, (s) => { cs = { ...cs, sample: s }; draw(); })),
        side),
      el("footer", { class: `rv-bar${pending ? "" : " decided"}` },
        el("span", { class: "rv-sentence" }, outcome(cs)),
        el("span", { class: "rv-bar-actions" },
          viewOnly ? el("span", { class: "muted" }, role === "auditor" ? "Auditors read changes; they do not decide them." : "View only: you cannot decide on changes here.") : null,
          !viewOnly && cs.state === "applied" && cs.run ? el("button", { class: "btn btn-ghost", type: "button", onclick: () => void runRevertDialog(cs, navigate),
            title: "Take back every applied change of this agent run, newest first" }, "Revert this run…") : null,
          !viewOnly && cs.state === "applied" ? el("button", { class: "btn", type: "button", onclick: revert, disabled: cs.in_flight !== undefined,
            title: cs.in_flight ? "A revert or approval of this change is running or its outcome is not known yet" : cs.writeback?.written?.status === "applied" ? "Takes the change back at the source first, only where each row still holds what the change wrote, then here." : undefined }, "Revert") : null,
          !viewOnly && (pending || cs.state === "stale") ? el("button", { class: "btn", type: "button", onclick: requestChanges }, "Request changes…") : null,
          !viewOnly && pending ? el("button", { class: "btn btn-primary", type: "button", onclick: approve, disabled: approveBlocked(cs) !== null || sampleBlocks(cs) !== null,
            title: approveBlocked(cs) ?? sampleBlocks(cs) ?? undefined }, approveLabel(cs)) : null)));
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
  // While an apply is in flight or its outcome unknown, look again every 10 s until it settles.
  const poll = window.setInterval(async () => {
    if (!page.isConnected) { window.clearInterval(poll); return; }
    if (!cs.in_flight && cs.state !== "unknown") return;
    try { cs = await changesetApi.get(workbook, id); draw(); } catch { /* the page stays as it is */ }
  }, 10_000);
}

/** Under an inbox row's tables: the key figure it moves most, and the pending changes whose
 *  evidence approving it would move. */
function inboxNotes(i: InboxItem): HTMLElement[] {
  const out: HTMLElement[] = [];
  const top = [...(i.figures ?? [])].sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta))[0];
  if (top && top.delta !== 0) out.push(el("span", { class: `inbox-move ${top.delta > 0 ? "fig-up" : "fig-down"}`, title: (i.figures ?? []).map(moveText).join("; ") }, moveText(top)));
  if (i.writes_to) out.push(el("span", { class: "inbox-link inbox-writes", title: "Approving writes this change to its source first" }, `writes to ${i.writes_to}`));
  const n = i.moves_premises_of?.length ?? 0;
  if (n) out.push(el("span", { class: "inbox-link", title: "Approving this changes data that other waiting changes relied on. They go stale and their agents propose again." }, `approving it makes ${n} other waiting change${n === 1 ? "" : "s"} stale`));
  return out;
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
      el("p", { class: "eyebrow" }, `Sign-off · ${counted(rows, "change")}`),
      el("ol", { class: "batch-list" }, ...chosen.map((i) => el("li", {}, el("strong", {}, i.title), el("span", { class: "muted mono" }, ` ${counts(totalOf(i))} · ${i.effect.map((t) => t.table).join(", ")}`),
        i.writes_to ? el("span", { class: "flag-taint" }, ` writes to ${i.writes_to}`) : null))),
      chosen.some((i) => i.writes_to) ? el("p", { class: "rv-margin-note" }, `Some of these write to their source on approval: ${[...new Set(chosen.filter((i) => i.writes_to).map((i) => i.writes_to))].join("; ")}.`) : null,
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

/** The sidebar of pages beside the workbook list: the same mark and the same two ways in. */
function rail(active: "review" | "workbooks", navigate: Navigate): HTMLElement {
  const item = (href: string, label: string, glyph: IconName, on: boolean) => el("a", { class: `nav-item${on ? " active" : ""}`, href, "aria-current": on ? "page" : false,
    onclick: (e: MouseEvent) => { e.preventDefault(); navigate(href); } }, el("span", { class: "nav-icon" }, icon(glyph)), el("span", { class: "nav-label" }, label));
  return el("aside", { class: "sidebar" },
    el("div", { class: "brand big" }, brandMark(26), el("span", { class: "wordmark" }, "alephgrid")),
    features().review ? el("nav", { class: "nav nav-review", "aria-label": "Review" }, item("/review", "Review", "review", active === "review"))
      : el("nav", { class: "nav nav-review", "aria-label": "Mentions" }, item("/review?show=mentions", "Mentions", "comment", active === "review")),
    el("nav", { class: "nav", "aria-label": "Library" }, item("/", "All workbooks", "home", active === "workbooks")));
}

/** Comments that name this person or are for them: where, by whom, and whether they looked. */
function mentionsSection(list: MentionNotice[], navigate: Navigate, again: () => void): HTMLElement {
  const go = (m: MentionNotice) => { void mentionApi.seen(m.comment).catch(() => {}); navigate(`/w/${encodeURIComponent(m.workbook)}?on=${m.sheet}&cell=${columnLetter(m.column)}${m.row + 1}&comments=1`); };
  const unseen = list.filter((m) => !m.seen);
  return el("section", { "aria-label": "Mentions" },
    unseen.length > 1 ? el("div", { class: "inbox-toolbar" }, el("button", { class: "btn", type: "button", onclick: () => void mentionApi.seen().then(again, toastError) }, "Mark all as read")) : null,
    list.length ? el("div", { class: "inbox-list", role: "list" }, ...list.map((m) => el("div", { class: "inbox-item inbox-item-plain", role: "listitem" },
      el("button", { class: "inbox-row mention-row", type: "button", onclick: () => go(m) }, el("span", { class: "nav-icon", "aria-hidden": "true" }, icon("comment")),
        el("span", { class: "inbox-body" },
          el("span", { class: "inbox-title" }, el(m.seen ? "span" : "strong", {}, m.assigned ? `${m.author} assigned you a comment` : `${m.author} mentioned you`)),
          el("span", { class: "inbox-what muted" }, el("span", {}, `${m.workbook_name} · ${columnLetter(m.column)}${m.row + 1}`))),
        el("span", { class: "inbox-flag" }, m.seen ? "" : "New"), el("span", { class: "muted inbox-age" }, ago(m.at))))))
      : el("div", { class: "inbox-empty" }, el("p", {}, el("strong", {}, "Nobody has mentioned you")), el("p", { class: "muted" }, "Comments that name you or are assigned to you are listed here.")));
}

/** `/review`: changes waiting for this person's decision, newest first. Select several to
 *  approve them in one sign-off. */
export async function inboxPage(app: HTMLElement, navigate: Navigate): Promise<void> {
  // Without the review group only the comments that name this person are shown.
  if (!features().review) {
    const mentions = await mentionApi.list();
    document.title = "Mentions · Alephgrid";
    app.replaceChildren(el("div", { class: "home-layout" }, rail("review", navigate), el("main", { class: "inbox", "aria-label": "Mentions" },
      el("header", { class: "inbox-head" }, el("h1", {}, "Mentions"), el("p", { class: "muted" }, "Comments that name you or are assigned to you.")),
      mentionsSection(mentions, navigate, () => void inboxPage(app, navigate)))));
    return;
  }
  const show = new URLSearchParams(location.search).get("show"), showDecided = show === "decided", showMentions = show === "mentions";
  const [items, decided, mentions]: [InboxItem[], DecidedItem[], MentionNotice[]] = await Promise.all([changesetApi.inbox(), showDecided ? changesetApi.decided() : Promise.resolve([]), mentionApi.list().catch(() => [])]);
  const unseen = mentions.filter((m) => !m.seen).length;
  const tab = (href: string, label: string, on: boolean) => el("a", { class: `inbox-tab${on ? " active" : ""}`, href, "aria-current": on ? "page" : false,
    onclick: (e: MouseEvent) => { e.preventDefault(); navigate(href); } }, label);
  const tabs = el("nav", { class: "inbox-tabs", "aria-label": "Changes" },
    tab("/review", `Waiting for you · ${items.length}`, !showDecided && !showMentions), tab("/review?show=decided", "Decided", showDecided),
    mentions.length || showMentions ? tab("/review?show=mentions", unseen ? `Mentions · ${unseen}` : "Mentions", showMentions) : null);
  const decidedSection = () => el("section", { "aria-label": "Decided" },
    decided.length ? el("div", { class: "inbox-list", role: "list" }, ...decided.map((d) => el("div", { class: "inbox-item inbox-item-plain", role: "listitem" },
      el("a", { class: "inbox-row", href: `/review/${encodeURIComponent(d.workbook)}/${encodeURIComponent(d.changeset)}`,
        onclick: (e: MouseEvent) => { e.preventDefault(); navigate(`/review/${encodeURIComponent(d.workbook)}/${encodeURIComponent(d.changeset)}`); } },
        agentTile(d.agent),
        el("span", { class: "inbox-body" },
          el("span", { class: "inbox-title" }, el("strong", {}, d.title)),
          el("span", { class: "inbox-what muted" }, el("span", {}, `${d.agent} · ${effectSentence(d.effect ?? []).replace(/\.$/, "")}`))),
        el("span", { class: `state-chip state-${d.state} inbox-flag` }, d.state.replace("_", " ")),
        el("span", { class: "muted inbox-age" }, ago(d.decided_at ?? d.created_at))))))
      : el("div", { class: "inbox-empty" },
        el("p", {}, el("strong", {}, "Nothing has been decided yet")),
        el("p", { class: "muted" }, "Changes you or others approve, reject or revert are listed here, each with its receipt.")));
  const open = (i: InboxItem) => navigate(`/review/${encodeURIComponent(i.workbook)}/${encodeURIComponent(i.changeset)}`);
  const chosen = new Set<string>();
  const keyOf = (i: InboxItem) => `${i.workbook}/${i.changeset}`;
  const approveSelected = el("button", { class: "btn btn-primary", type: "button", disabled: true, hidden: true }, "Approve selected…");
  const selectAll = el("input", { type: "checkbox", "aria-label": "Select every change" }) as HTMLInputElement;
  const boxes: HTMLInputElement[] = [];
  const refresh = () => {
    approveSelected.disabled = chosen.size === 0;
    approveSelected.hidden = chosen.size === 0;
    approveSelected.textContent = chosen.size ? `Approve ${chosen.size} selected…` : "Approve selected…";
    selectAll.checked = items.length > 0 && chosen.size === items.length;
    selectAll.indeterminate = chosen.size > 0 && chosen.size < items.length;
  };
  const sorted = items.sort((a, b) => b.created_at - a.created_at);
  const rows = sorted.map((i) => {
    const box = el("input", { type: "checkbox", class: "inbox-pick", "aria-label": `Select “${i.title}”`, disabled: i.outcome_unknown === true,
      title: i.outcome_unknown ? "An approval of this change is running or its outcome is not known yet" : undefined }) as HTMLInputElement;
    box.addEventListener("change", () => { if (box.checked) chosen.add(keyOf(i)); else chosen.delete(keyOf(i)); refresh(); });
    boxes.push(box);
    const link = el("a", { class: "inbox-row", href: `/review/${encodeURIComponent(i.workbook)}/${encodeURIComponent(i.changeset)}`, onclick: (e: MouseEvent) => { e.preventDefault(); open(i); } },
      agentTile(i.agent),
      el("span", { class: "inbox-body" },
        el("span", { class: "inbox-title" }, el("strong", {}, i.title)),
        el("span", { class: "inbox-what muted" }, el("span", {}, `${i.agent} · ${effectSentence(i.effect).replace(/\.$/, "")}`), ...inboxNotes(i))),
      i.outcome_unknown ? el("span", { class: "inbox-unknown inbox-flag", title: "It is never sent again automatically; the server settles it within minutes" }, "Outcome unknown")
        : i.taint?.length ? el("span", { class: "flag-taint inbox-flag", title: "The agent read text that could carry instructions" }, "Look closely")
        : i.approvals ? el("span", { class: "check-mark check-pass inbox-flag", title: "A rule asks several people to approve it" }, `${i.approvals} approved`) : el("span", { class: "inbox-flag" }),
      el("span", { class: "muted inbox-age" }, ago(i.created_at)));
    return { item: el("div", { class: "inbox-item", role: "listitem" }, box, link), link };
  });
  selectAll.addEventListener("change", () => {
    chosen.clear();
    boxes.forEach((b, k) => { if (b.disabled) return; b.checked = selectAll.checked; if (selectAll.checked) chosen.add(keyOf(sorted[k])); });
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
      el("h1", {}, "Review"),
      el("p", { class: "muted" }, "Changes by agents that need your approval.")),
    tabs,
    showMentions ? mentionsSection(mentions, navigate, () => void inboxPage(app, navigate)) : showDecided ? decidedSection() : el("section", { "aria-label": "Needs your review" },
      rows.length ? el("div", { class: "inbox-toolbar" },
        el("label", { class: "inbox-select-all" }, selectAll, el("span", { class: "eyebrow" }, "Select all")),
        approveSelected) : null,
      rows.length ? el("div", { class: "inbox-list", role: "list" }, ...rows.map((r) => r.item))
        : el("div", { class: "inbox-empty" },
          el("p", {}, el("strong", {}, "Nothing is waiting for your review")),
          el("p", { class: "muted" }, "When a connected agent proposes a change, it appears here, with the old and new values side by side. To connect one, open a space's menu on the workbooks page and choose Agent connections."),
          el("button", { class: "btn", type: "button", onclick: () => navigate("/") }, "Go to workbooks"))));
  app.replaceChildren(el("div", { class: "home-layout" }, rail("review", navigate), page));
  let at = -1;
  const keys = (e: KeyboardEvent) => {
    if (!page.isConnected) { document.removeEventListener("keydown", keys); return; }
    if (!rows.length || e.metaKey || e.ctrlKey || (e.target as HTMLElement).closest("input, textarea, select, [role=dialog]")) return;
    if (e.key === "j" || e.key === "k") { at = Math.max(0, Math.min(rows.length - 1, at + (e.key === "j" ? 1 : -1))); rows[at].link.focus(); e.preventDefault(); }
    else if (e.key === "x" && at >= 0) { boxes[at].click(); e.preventDefault(); }
  };
  document.addEventListener("keydown", keys);
}
