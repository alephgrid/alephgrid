// Changesets: review what agents propose (backlog E4). A changeset is a pull request for
// data: the agent's operation was previewed (run and rolled back) and its effect is shown
// here, with the rows it would insert, change and delete. Approving applies exactly that
// effect, or tells you the data moved since and nothing was written; rejecting sends your
// comment back to the agent; an applied changeset can be reverted.

import { api, http, seg } from "./api";
import { withStepUp } from "./agents";
import { el, formDialog, openModal, toast, toastError } from "./ui";
import { needsPasskey, signDecision, type PasskeyAssertion } from "./passkeys";

type TableEffect = {
  table: string; created: boolean; inserted: number; updated: number; deleted: number; columns: string[];
  sample_inserted: Record<string, unknown>[]; sample_updated_before: Record<string, unknown>[];
  sample_updated_after: Record<string, unknown>[]; sample_deleted: Record<string, unknown>[];
};

export type ChangesetView = {
  changeset: string; workbook: string; state: string; title: string; rationale: string; proposer: string;
  op: { kind: string; sql?: string; name?: string; table?: string; columns?: string[]; rows?: unknown[][] };
  samples: TableEffect[]; digest: string; base_revision: number; taint: string[]; reason?: string | null;
  decided_by?: string | null; decided_at?: number | null; applied_revision?: number | null; created_at: number;
  review_link: string; receipt?: { seq: number; hash: string; kid: string };
};

export type InboxItem = {
  changeset: string; workbook: string; title: string; agent: string; created_at: number;
  effect: { table: string; inserted: number; updated: number; deleted: number; created: boolean }[]; taint: string[]; review_link: string;
};

export const changesetApi = {
  inbox: () => http<InboxItem[]>("GET", "/api/changesets"),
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

function counts(t: { inserted: number; updated: number; deleted: number; created: boolean }): string {
  const parts = [];
  if (t.created) parts.push("new table");
  if (t.inserted) parts.push(`+${t.inserted.toLocaleString()} rows`);
  if (t.updated) parts.push(`${t.updated.toLocaleString()} changed`);
  if (t.deleted) parts.push(`−${t.deleted.toLocaleString()} deleted`);
  return parts.join(", ") || "no rows";
}

/** A small table of sample rows, each row tinted by its kind. */
function sampleTable(rows: Record<string, unknown>[], kind: "inserted" | "deleted" | "before" | "after", against?: Record<string, unknown>[]): HTMLElement | null {
  if (!rows.length) return null;
  const cols = Object.keys(rows[0]).filter((c) => c !== "_rf_id");
  const head = el("tr", {}, ...cols.map((c) => el("th", { scope: "col" }, c)));
  const body = rows.map((r, i) => el("tr", { class: `cs-row cs-${kind}` }, ...cols.map((c) => {
    const v = r[c];
    const text = v === null || v === undefined ? "" : typeof v === "object" ? JSON.stringify(v) : String(v);
    const changed = against && against[i] && JSON.stringify(against[i][c]) !== JSON.stringify(v);
    return el("td", { class: changed ? "cs-changed" : "", title: changed ? `was ${JSON.stringify(against![i][c])}` : "" }, text);
  })));
  return el("div", { class: "cs-sample" }, el("table", { class: "cs-table", "aria-label": `${kind} rows` }, el("thead", {}, head), el("tbody", {}, ...body)));
}

function describeOp(op: ChangesetView["op"]): HTMLElement {
  switch (op.kind) {
    case "sql_change": return el("pre", { class: "mono cs-sql" }, op.sql ?? "");
    case "create_table_from_query": return el("div", {}, el("p", {}, `New table “${op.name}” from:`), el("pre", { class: "mono cs-sql" }, op.sql ?? ""));
    case "append_rows": return el("p", {}, `Append ${op.rows?.length ?? 0} row(s) to “${op.table}” (${(op.columns ?? []).join(", ")}).`);
    default: return el("pre", { class: "mono" }, JSON.stringify(op, null, 2));
  }
}

/** Review one changeset: what the agent wants, what it would do, and the decision. */
export function reviewDialog(workbook: string, id: string, onDone?: () => void): void {
  const body = el("div", { class: "cs-body" }, el("p", { class: "muted" }, "Loading…"));
  const dialog = el("div", { class: "dialog panel-dialog cs-dialog" }, el("h2", {}, "Review agent change"), body);
  const modal = openModal(dialog, () => { modal.close(); onDone?.(); });
  const render = async () => {
    let cs: ChangesetView;
    try { cs = await changesetApi.get(workbook, id); } catch (e) { body.replaceChildren(el("p", { class: "dialog-error" }, (e as Error).message)); return; }
    const act = (f: () => Promise<ChangesetView>, done: string) => async () => {
      try {
        const after = await withStepUp(f);
        toast(after.state === "stale" ? "The data changed since the review; nothing was written" : done, after.state === "stale" ? "info" : "success");
        await render();
      } catch (e) { toastError(e, body); }
    };
    const reject = async () => {
      const v = await formDialog("Reject this change", [{ name: "comment", label: "What should the agent change?", type: "textarea" }], "Reject");
      if (!v) return;
      await act(() => changesetApi.decideSigned(workbook, id, false, v.comment), "Rejected; the agent sees your comment")();
    };
    const pending = cs.state === "pending";
    const parts: (Node | null)[] = [
      el("div", { class: "cs-head" },
        el("strong", { class: "cs-title" }, cs.title),
        el("span", { class: `badge cs-state cs-state-${cs.state}` }, cs.state),
        el("span", { class: "muted" }, ` proposed by ${cs.proposer} · ${new Date(cs.created_at).toLocaleString()}`)),
      cs.taint.length ? el("div", { class: "cs-taint", role: "note" }, el("strong", {}, "Look closely: "),
        "while preparing this, the agent read text that could carry instructions to it (", cs.taint.join("; "), ").") : null,
      cs.reason ? el("p", { class: cs.state === "stale" || cs.state === "failed" ? "dialog-error" : "muted" }, cs.reason) : null,
      cs.rationale ? el("blockquote", { class: "cs-rationale" }, cs.rationale) : null,
      describeOp(cs.op),
      ...cs.samples.map((t) => el("section", { class: "cs-effect" },
        el("h3", {}, `${t.table}: ${counts(t)}`),
        t.created ? el("p", { class: "muted" }, `Columns: ${t.columns.join(", ")}`) : null,
        t.inserted ? el("h4", {}, `Inserted${t.inserted > t.sample_inserted.length ? ` (first ${t.sample_inserted.length})` : ""}`) : null,
        sampleTable(t.sample_inserted, "inserted"),
        t.updated ? el("h4", {}, `Changed${t.updated > t.sample_updated_after.length ? ` (first ${t.sample_updated_after.length})` : ""}: new values, old ones on hover`) : null,
        sampleTable(t.sample_updated_after, "after", t.sample_updated_before),
        t.deleted ? el("h4", {}, `Deleted${t.deleted > t.sample_deleted.length ? ` (first ${t.sample_deleted.length})` : ""}`) : null,
        sampleTable(t.sample_deleted, "deleted"))),
      el("p", { class: "muted mono cs-digest" }, `effect ${cs.digest.slice(0, 16)}… · from revision ${cs.base_revision}${cs.receipt ? ` · receipt #${cs.receipt.seq}` : ""}`),
      el("div", { class: "dialog-actions" },
        pending ? el("button", { class: "btn btn-primary", type: "button", onclick: act(() => changesetApi.decideSigned(workbook, id, true), "Applied") }, "Approve and apply") : null,
        pending || cs.state === "stale" ? el("button", { class: "btn", type: "button", onclick: reject }, "Reject…") : null,
        cs.state === "applied" ? el("button", { class: "btn", type: "button", onclick: act(() => changesetApi.revert(workbook, id), "Reverted") }, "Revert") : null,
        el("button", { class: "btn", type: "button", onclick: () => { modal.close(); onDone?.(); } }, "Close")),
    ];
    body.replaceChildren(...parts.filter((p): p is Node => p !== null));
  };
  void render();
}

/** Pending changesets across the workbooks you decide on. */
export function inboxDialog(): void {
  const body = el("div", {}, el("p", { class: "muted" }, "Loading…"));
  const dialog = el("div", { class: "dialog panel-dialog" }, el("h2", {}, "Agent changes to review"), body);
  const modal = openModal(dialog, () => modal.close());
  const render = async () => {
    try {
      const items = await changesetApi.inbox();
      body.replaceChildren(items.length
        ? el("div", { class: "member-table", role: "table", "aria-label": "Pending changes" }, ...items.map((i) => el("div", { class: "member-row", role: "row" },
          el("span", { role: "cell" }, el("strong", {}, i.title), el("span", { class: "muted" }, ` by ${i.agent}`), i.taint?.length ? el("span", { class: "badge cs-taint-badge" }, "look closely") : null),
          el("span", { role: "cell", class: "muted" }, i.effect.map((t) => `${t.table}: ${counts(t)}`).join("; ")),
          el("span", { role: "cell" }, el("button", { class: "btn small", onclick: () => reviewDialog(i.workbook, i.changeset, () => void render()) }, "Review")))))
        : el("p", { class: "muted" }, "Nothing to review. Agents propose changes with the propose_* tools; they appear here."));
    } catch (e) { body.replaceChildren(el("p", { class: "dialog-error" }, (e as Error).message)); }
  };
  void render();
}

/** A hub button with the number of changes waiting for you (hidden when there are none). */
export function inboxButton(): HTMLElement {
  const btn = el("button", { class: "btn inbox-btn", type: "button", hidden: true, onclick: inboxDialog }, "Review");
  changesetApi.inbox().then((items) => {
    if (!items.length) return;
    btn.hidden = false;
    btn.textContent = `Review (${items.length})`;
  }).catch(() => {});
  return btn;
}

void api;
