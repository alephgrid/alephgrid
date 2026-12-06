// Changesets: the API for what agents propose (backlog E4); the screens are in review.ts. A changeset is a pull request for
// data: the agent's operation was previewed (run and rolled back) and its effect is shown
// here, with the rows it would insert, change and delete. Approving applies exactly that
// effect, or tells you the data moved since and nothing was written; rejecting sends your
// comment back to the agent; an applied changeset can be reverted.

import { http, seg } from "./api";
import { needsPasskey, signBatch, signDecision, type PasskeyAssertion } from "./passkeys";
import type { Approval, Check, CheckResult, LockVerification, PeriodLock, RuleAction, SpaceRole } from "./protocol";

/** How a changeset is approved under the space's rules (docs/GOVERNED_SCALE_PLAN.md B3). */
export type ChangesetPolicy = {
  /** The rule that applies now; null: one person decides. */
  rule: { id: string; name: string; action: RuleAction; approvals?: number; role?: SpaceRole; max_rows?: number; digest: string } | null;
  needed: number;
  approvals: (Approval & { name?: string | null })[];
  /** Rules that matched but did not apply, and why. */
  skipped: string[];
  auto_approved?: boolean;
};

type TableEffect = {
  table: string; created: boolean; inserted: number; updated: number; deleted: number; columns: string[];
  sample_inserted: Record<string, unknown>[]; sample_updated_before: Record<string, unknown>[];
  sample_updated_after: Record<string, unknown>[]; sample_deleted: Record<string, unknown>[];
};

export type ChangesetView = {
  changeset: string; workbook: string; state: string; title: string; rationale: string; proposer: string;
  op: { kind: string; sql?: string; name?: string; table?: string; columns?: string[]; rows?: unknown[][] };
  samples: TableEffect[]; digest: string; base_revision: number; taint: string[]; reason?: string | null;
  /** The workbook's tie-out checks after this change (it cannot be approved while one fails). */
  checks?: CheckResult[];
  /** The approval rule that applies and the approvals so far. */
  policy?: ChangesetPolicy;
  /** A sentence for the person who just acted (an approval recorded, say). */
  note?: string;
  decided_by?: string | null; decided_at?: number | null; applied_revision?: number | null; created_at: number;
  review_link: string; receipt?: { seq: number; hash: string; kid: string };
  /** The agent's and the deciding person's names, for reading (ids stay in proposer/decided_by). */
  proposer_name?: string | null; decided_by_name?: string | null;
};

export type InboxItem = {
  changeset: string; workbook: string; title: string; agent: string; created_at: number;
  effect: { table: string; inserted: number; updated: number; deleted: number; created: boolean }[]; taint: string[]; review_link: string;
  /** People who approved it so far (a rule may ask for several). */
  approvals?: number;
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

export const changesetApi = {
  inbox: () => http<InboxItem[]>("GET", "/api/changesets"),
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
  decide: (wb: string, id: string, approve: boolean, comment?: string, assertion?: PasskeyAssertion) =>
    http<ChangesetView>("POST", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/decide`, { approve, comment, assertion }),
  /** Decide; when you have a passkey, the server asks for it and the decision is signed with it. */
  decideSigned: async (wb: string, id: string, approve: boolean, comment?: string): Promise<ChangesetView> => {
    try {
      return await changesetApi.decide(wb, id, approve, comment);
    } catch (e) {
      if (!needsPasskey(e)) throw e;
      return await changesetApi.decide(wb, id, approve, comment, await signDecision(wb, id, approve));
    }
  },
  revert: (wb: string, id: string) => http<ChangesetView>("POST", `/api/workbooks/${seg(wb)}/changesets/${seg(id)}/revert`),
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
