// Changesets: the API for what agents propose (backlog E4); the screens are in review.ts. A changeset is a pull request for
// data: the agent's operation was previewed (run and rolled back) and its effect is shown
// here, with the rows it would insert, change and delete. Approving applies exactly that
// effect, or tells you the data moved since and nothing was written; rejecting sends your
// comment back to the agent; an applied changeset can be reverted.

import { http, seg } from "./api";
import { needsPasskey, signBatch, signDecision, type PasskeyAssertion } from "./passkeys";
import type { TrustView } from "./trust";
import type { Approval, BudgetUsage, Check, CheckResult, CitedRows, CoveredTable, ExposureBudget, ExposureLine, FigureImpact, FigureSource, KeyFigure, LockVerification, MentionNotice, PeriodLock, Premise, RevertPlan, RevertRefusal, RuleAction, SampleEvaluation, SampleRule, SpaceRole, Stratum, TrustBar, UnreadRows } from "./protocol";

/** How a changeset is approved under the space's rules (docs/TEAMS.md). */
export type ChangesetPolicy = {
  /** The rule that applies now; null: one person decides. */
  rule: { id: string; name: string; action: RuleAction; approvals?: number; role?: SpaceRole; max_rows?: number; sample?: SampleRule | null; trust?: TrustBar | null; require_read?: boolean | null; digest: string } | null;
  needed: number;
  approvals: (Approval & { name?: string | null })[];
  /** Rules that matched but did not apply, and why. */
  skipped: string[];
  auto_approved?: boolean;
};

type TableEffect = {
  table: string; created: boolean; inserted: number; updated: number; deleted: number; columns: string[];
  /** Columns whose values the change sets in updated rows. */
  changed_columns?: string[];
  sample_inserted: Record<string, unknown>[]; sample_updated_before: Record<string, unknown>[];
  sample_updated_after: Record<string, unknown>[]; sample_deleted: Record<string, unknown>[];
};

/** One row of a sampled check, with its mark (people see these while it is pending). */
export type SampleRowView = {
  kind: string; band: string; id: number; before?: Record<string, unknown> | null; after?: Record<string, unknown> | null;
  verdict?: "correct" | "wrong" | null; reason?: string | null; by?: string | null;
  /** Monetary-unit sampling: the row's amount, and whether it was drawn for certain. */
  amount?: number | null; certain?: boolean;
};

/** The sampled check of a change (docs/TEAMS.md). `drawn` false: the rule asks for one, none was drawn yet. */
export type SampleView = {
  required: true; drawn: boolean; planned: number; terms: SampleRule;
  table?: string; population?: number; sampled?: number; strata?: Stratum[]; strata_column?: string | null;
  commitment?: string; commit_receipt?: number | null; population_digest?: string; digest?: string;
  evaluation?: SampleEvaluation; rows?: SampleRowView[];
  /** Revealed once the change is decided. */
  seed?: string;
  /** `rows` or `amount` (monetary-unit sampling), with the amount drawn by and the threshold. */
  method?: string; amount_total?: number | null; certain_above?: number | null; zero_amount_rows?: number;
  /** Sequential sampling: this look, the most the rule allows, and how many rows the next would hold. */
  stage?: number; stages?: number; expand_to?: number | null;
};

/** What the agent's run read (read proof): the Merkle root of its reads, what they covered,
 *  rows the change touches that no read returned, and the rows it cited. No values. */
export type ReadsView = {
  root: string; run: string; reads: number; dropped: number;
  tables: CoveredTable[]; unread: UnreadRows[]; because: CitedRows[];
};

export type ChangesetView = {
  changeset: string; workbook: string; state: string; title: string; rationale: string; proposer: string;
  /** The agent run it came from (a run label, or the session's run id). */
  run?: string | null;
  op: { kind: string; sql?: string; name?: string; table?: string; columns?: string[]; rows?: unknown[][] };
  samples: TableEffect[]; digest: string; base_revision: number; taint: string[]; reason?: string | null;
  /** The workbook's tie-out checks after this change (it cannot be approved while one fails). */
  checks?: CheckResult[];
  /** The approval rule that applies and the approvals so far. */
  policy?: ChangesetPolicy;
  /** The agent reads it relied on (premise pins), checked against the data now while it waits. */
  premises?: Premise[];
  premises_digest?: string | null;
  /** The workbook's key figures before and after this change. */
  figures?: FigureImpact[];
  /** What this change does to its agent's exposure budgets now. */
  exposure?: ExposureLine[];
  /** The sampled check, when the rule asks for one. */
  sample?: SampleView;
  /** The proposer's earned record on what it writes, and the records of the writers it overwrites. */
  trust?: TrustView;
  /** The read proof of the agent's run (null: proposed without one). */
  reads?: ReadsView | null;
  /** A sentence for the person who just acted (an approval recorded, say). */
  note?: string;
  /** A change to a linked table (track E): whether approving writes it to the table's source
   *  (`writes`), in a sentence (`note`), and what was written there once applied. */
  writeback?: {
    source?: string; table?: string; writes?: boolean; link?: string; note?: string;
    /** The kind of source (`postgres`, `snowflake`, …) and what writing to it promises. */
    kind?: string; guarantee?: string;
    written?: SourceWrite;
    /** The compensating change that took it back at the source. */
    reverted?: SourceWrite;
  };
  decided_by?: string | null; decided_at?: number | null; applied_revision?: number | null; created_at: number;
  review_link: string; receipt?: { seq: number; hash: string; kid: string };
  /** The receipt of the revert, once an applied change was reverted. */
  revert_receipt?: { seq: number; hash: string; kid: string };
  /** An approval or revert of this change that is still running, or whose outcome is unknown
   *  (a lost connection while the source committed, a crash): approving and reverting wait. */
  in_flight?: InFlight;
  /** The agent's and the deciding person's names, for reading (ids stay in proposer/decided_by). */
  proposer_name?: string | null; decided_by_name?: string | null;
  /** People beside the proposer who typed some of a change to a source. */
  author_names?: string[];
};

/** `GET …/reads`: the read proof for people. */
export type ReadProofView = {
  root: string | null; recomputed_root?: string; verified?: boolean; run?: string; dropped?: number; note?: string; method?: string;
  leaves?: { seq: number; tool: string; request_sha256: string; revision: number; at_ms: number; leaf_hash: string; inclusion_proof: string[];
    tables: { table: string; coverage: string; rows: number; data_rev: number; bitmap_sha256: string; ids: number[] | null }[] }[];
};

/** A write to a linked table's source, as the ledger settled it. */
export type SourceWrite = {
  table: string; transaction: string | null; inserted?: number; updated?: number; deleted?: number; method?: string; status: string;
  at_ms?: number | null; rows_digest?: string; returned_digest?: string | null; marker?: boolean; log_position?: string | null; evidence?: string; recovered?: boolean;
  /** The source's own commit evidence, the same fields for every target (Postgres: the transaction id, its commit time and the WAL position). */
  source_evidence?: SourceEvidence;
  /** Which guards ran: the rows the change only read, checked at the source or only in the copy. */
  guards?: {
    isolation?: string; premises_in_copy?: number;
    reads_at_source?: { table: string; source: string; rows: number; whole: boolean; held: string }[];
    reads_in_copy_only?: { table: string; source: string; why: string }[];
  };
};

/** An apply or revert in flight: `running`, or `unknown` (never resent automatically; the reconciler settles it). */
export type InFlight = {
  kind: "apply" | "revert" | string; status: "running" | "unknown"; by: string; since: number;
  detail?: string | null; source?: string | null; transaction?: string | null;
};

/** What a receipt keeps of a commit at (or a read of) an external target, so it can be checked there. */
export type SourceEvidence = {
  target: string; connection: string; object: string; commit_id?: string | null; committed_at?: string | null;
  log_position?: string | null; snapshot?: string | null; evidence: string; check?: string | null; details?: Record<string, unknown> | null;
};

export type InboxItem = {
  changeset: string; workbook: string; title: string; agent: string; created_at: number;
  effect: { table: string; inserted: number; updated: number; deleted: number; created: boolean }[]; taint: string[]; review_link: string;
  /** People who approved it so far (a rule may ask for several). */
  approvals?: number;
  /** The source approving it writes to (a linked table with write-back on, at proposal). */
  writes_to?: string | null;
  /** Key figures it moves. */
  figures?: { name: string; unit: string; delta: number; before?: number | null }[];
  /** Other pending changesets whose evidence approving this one would move. */
  moves_premises_of?: string[];
  /** An approval of it is running or its outcome is unknown: it cannot be approved again until settled. */
  outcome_unknown?: boolean;
};

/** A decided changeset in Review's "Decided" list. */
export type DecidedItem = {
  changeset: string; workbook: string; title: string; agent: string; created_at: number;
  effect: { table: string; inserted: number; updated: number; deleted: number; created: boolean }[];
  /** applied, rejected, reverted, partly_reverted, stale, withdrawn or failed. */
  state: string; decided_at?: number | null;
};

/** One changeset's outcome in a batch approval. `not_decided`: the batch stopped before it. */
export type BatchResult = {
  workbook: string; changeset: string; title?: string; state: string; reason?: string | null; note?: string | null;
  receipt?: { seq: number; hash: string; kid: string } | null;
};

export type BatchOutcome = {
  results: BatchResult[];
  /** The changeset the batch stopped at, and why. */
  stopped: { workbook: string; changeset: string; title?: string; reason: string } | null;
  digest: string; receipt?: { seq: number; hash: string; kid: string }; passkey_signed?: boolean;
};

/** Comments that name the person who is signed in. */
export const mentionApi = {
  list: () => http<MentionNotice[]>("GET", "/api/mentions"),
  /** They have looked at one, or at all of them. */
  seen: (comment?: string) => http<void>("POST", "/api/mentions/seen", comment ? { comment } : {}),
};

export const changesetApi = {
  inbox: () => http<InboxItem[]>("GET", "/api/changesets"),
  /** The changes decided most recently, across the workbooks this person may open. */
  decided: () => http<DecidedItem[]>("GET", "/api/changesets?state=decided"),
  /** Approve several changesets in one sign-off; with a passkey, it signs the whole list once. */
  approveBatch: async (items: { workbook: string; changeset: string }[]): Promise<BatchOutcome> => {
    try {
      return await http<BatchOutcome>("POST", "/api/changesets/approve", { items });
    } catch (e) {
      if (!needsPasskey(e)) throw e;
      return await http<BatchOutcome>("POST", "/api/changesets/approve", { items, assertion: await signBatch(items) });
    }
  },
  list: (wb: string, state?: string) => http<ChangesetView[]>("GET", `/api/workbooks/${seg(wb)}/changesets${state ? `?state=${encodeURIComponent(state)}` : ""}`),
  get: (wb: string, id: string) => http<ChangesetView>("GET", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}`),
  decide: (wb: string, id: string, approve: boolean, comment?: string, assertion?: PasskeyAssertion, fullReview?: boolean) =>
    http<ChangesetView>("POST", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/decide`, { approve, comment, assertion, full_review: fullReview || undefined }),
  /** Decide; when you have a passkey, the server asks for it and the decision is signed with it.
   *  `fullReview`: the person confirms they checked every row (a sampled check may ask for it). */
  decideSigned: async (wb: string, id: string, approve: boolean, comment?: string, fullReview?: boolean): Promise<ChangesetView> => {
    try {
      return await changesetApi.decide(wb, id, approve, comment, undefined, fullReview);
    } catch (e) {
      if (!needsPasskey(e)) throw e;
      return await changesetApi.decide(wb, id, approve, comment, await signDecision(wb, id, approve), fullReview);
    }
  },
  /** Draw the sample of a sampled check (when the rule asks for one and none was drawn). */
  drawSample: (wb: string, id: string) => http<SampleView>("POST", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/sample`),
  /** Mark sampled rows correct or wrong (`clear` takes a mark back). */
  markSample: (wb: string, id: string, marks: { kind: string; id: number; verdict: "correct" | "wrong" | "clear"; reason?: string }[]) =>
    http<SampleView>("PUT", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/sample`, { marks }),
  /** Draw the next look of a sequential sample (same seed, more rows). */
  expandSample: (wb: string, id: string) => http<SampleView>("POST", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/sample/expand`),
  /** The full read proof: every leaf, its inclusion proof, and the row ids read while kept. */
  reads: (wb: string, id: string) => http<ReadProofView>("GET", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/reads`),
  /** `planDigest`: revert only the rows later work left untouched, exactly as in that plan. */
  revert: (wb: string, id: string, planDigest?: string) =>
    http<ChangesetView>("POST", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/revert`, planDigest ? { plan_digest: planDigest } : undefined),
  /** The three-way revert plan: which rows can be taken back, and the cells later work changed since. */
  revertPlan: (wb: string, id: string) => http<RevertPlanView>("GET", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/revert-plan`),
  /** The applied changes of an agent run, newest first, each with its revert plan. */
  runPlan: (connection: string, run: string) => http<RunPlan>("POST", "/api/runs/revert/plan", { connection, run }),
  /** Revert a whole run as one reviewed operation: newest first, stopping at the first conflict. */
  revertRun: (connection: string, run: string, digest: string) => http<RunOutcome>("POST", "/api/runs/revert", { connection, run, digest }),
};

/** A three-way revert plan, and whether the change was written to a source (its conflicts there are listed too). */
export type RevertPlanView = { plan: RevertPlan; source?: string | null };

/** One applied change of a run, newest first. */
export type RunItem = {
  workbook: string; changeset: string; title: string; decided_at?: number | null; tables: string[]; conflicts: number; untouched: number; source?: string | null;
  /** Why it cannot be taken back at all (no longer kept for undo, its table gone). */
  refusal?: string | null;
};
export type RunPlan = { connection: string; agent?: string | null; run: string; items: RunItem[]; digest: string };
export type RunOutcome = {
  results: { workbook: string; changeset: string; title?: string; state: string; reason?: string | null; receipt?: { seq: number } | null }[];
  stopped: { workbook: string; changeset: string; title?: string; reason: string } | null;
  receipt?: { seq: number; hash: string; kid: string };
};

/** Tie-out checks of a workbook (read-only queries every changeset must pass). */
export const checksApi = {
  list: (wb: string) => http<Check[]>("GET", `/api/workbooks/${seg(wb)}/checks`),
  add: (wb: string, c: { name: string; sql: string; description: string }) => http<Check>("POST", `/api/workbooks/${seg(wb)}/checks`, c),
  update: (wb: string, id: string, c: { name: string; sql: string; description: string }) => http<Check>("PUT", `/api/workbooks/${seg(wb)}/checks/${seg(id)}`, c),
  remove: (wb: string, id: string) => http<void>("DELETE", `/api/workbooks/${seg(wb)}/checks/${seg(id)}`),
  run: (wb: string) => http<CheckResult[]>("POST", `/api/workbooks/${seg(wb)}/checks/run`),
};

/** Period locks of a workbook: rows of a table dated on or before a day, which no change may touch. */
export const locksApi = {
  list: (wb: string) => http<PeriodLock[]>("GET", `/api/workbooks/${seg(wb)}/locks`),
  add: (wb: string, l: { table: string; date_column: string; through: string; note: string }) =>
    http<PeriodLock & { receipt?: { seq: number; hash: string; kid: string } }>("POST", `/api/workbooks/${seg(wb)}/locks`, l),
  remove: (wb: string, id: string) => http<void>("DELETE", `/api/workbooks/${seg(wb)}/locks/${seg(id)}`),
  verify: (wb: string, id: string) => http<LockVerification>("GET", `/api/workbooks/${seg(wb)}/locks/${seg(id)}/verify`),
};

/** A key figure with its value now. */
export type FigureNow = KeyFigure & { value?: number | null; error?: string | null };

/** One writer's share of a key figure's move ("explain the move"). */
export type MoveBucket = {
  writer: string; kind: "agent" | "person" | "sync" | "others"; name: string; share: number | null;
  changes: { revision: number; op: string; at_ms: number; table?: string | null; changeset?: string | null; title?: string | null; state?: string | null }[];
  refused: RevertRefusal[]; skipped?: string | null;
};

export type MoveExplained = {
  figure: KeyFigure; since_ms: number; now: number | null; start: number | null; move: number | null;
  buckets: MoveBucket[]; not_split: number | null;
  not_reversible: { revision: number; op: string; at_ms: number; writer: string; changeset?: string | null }[];
  not_reversible_count: number; notes: string[];
};

export type AiOffView = {
  since_ms: number;
  figures: { figure: string; name: string; unit: string; reported: number | null; without_agents: number | null; difference: number | null; error?: string | null }[];
  by_agent: { connection: string; name: string; changesets: number; values: { figure: string; difference: number | null }[]; refused: RevertRefusal[]; skipped?: string | null }[];
  by_changeset: { changeset: string; title?: string | null; agent?: string | null; revision?: number | null; at_ms?: number | null; values: { figure: string; difference: number | null }[]; refused: RevertRefusal[]; skipped?: string | null }[];
  not_taken_back: { changeset?: string | null; title?: string | null; revision: number; at_ms: number }[];
  agent_changesets: number; refused: RevertRefusal[]; notes: string[];
};

type FigureBody = { name: string; source: FigureSource; query: string; cell: string; unit: string; note: string };

/** Key figures of a workbook: the numbers every change shows its effect on. */
export const figuresApi = {
  list: async (wb: string) => (await http<{ figures: FigureNow[] }>("GET", `/api/workbooks/${seg(wb)}/figures`)).figures,
  add: (wb: string, f: FigureBody) => http<KeyFigure & { receipt?: { seq: number; hash: string; kid: string } }>("POST", `/api/workbooks/${seg(wb)}/figures`, f),
  update: (wb: string, id: string, f: FigureBody) => http<KeyFigure>("PUT", `/api/workbooks/${seg(wb)}/figures/${seg(id)}`, f),
  remove: (wb: string, id: string) => http<void>("DELETE", `/api/workbooks/${seg(wb)}/figures/${seg(id)}`),
  explain: (wb: string, id: string, since: number) => http<MoveExplained>("GET", `/api/workbooks/${seg(wb)}/figures/${seg(id)}/explain?since=${since}`),
  aiOff: (wb: string, since: number) => http<AiOffView>("GET", `/api/workbooks/${seg(wb)}/figures/ai-off?since=${since}`),
};

/** Exposure budgets of an agent connection, with what it used of each. */
export const exposureApi = {
  get: async (connection: string) => (await http<{ budgets: BudgetUsage[] }>("GET", `/api/agents/${seg(connection)}/exposure`)).budgets,
  put: (connection: string, budgets: ExposureBudget[]) => http<{ budgets: BudgetUsage[]; receipt?: { seq: number } }>("PUT", `/api/agents/${seg(connection)}/exposure`, { budgets }),
};

/** An amount as people read it, with its unit: a symbol such as $ goes before it, a word after. */
export function showAmount(unit: string, v: number, signed = false): string {
  const a = Math.abs(v);
  const n = a >= 1e6 ? `${(a / 1e6).toFixed(2)}M` : a >= 1e4 ? `${(a / 1e3).toFixed(1)}k` : a.toLocaleString(undefined, { maximumFractionDigits: 2 });
  const sign = v < 0 ? "−" : signed && v > 0 ? "+" : "";
  const u = unit.trim();
  if (!u) return `${sign}${n}`;
  if (u === "%") return `${sign}${n}%`;
  if ([...u].length === 1 && !/[\p{L}\p{N}]/u.test(u)) return `${sign}${u}${n}`;
  return `${sign}${n} ${u}`;
}

/** A key figure's move as one line: "−$1.24M Q1 commit". */
export function moveText(f: { name: string; unit: string; delta: number }): string {
  return `${showAmount(f.unit, f.delta, true)} ${f.name}`;
}
