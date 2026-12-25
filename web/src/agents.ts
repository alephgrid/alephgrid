// M.07: Agent connections. An owner gives an MCP client read-only access to a space's
// workbooks (all of them, or some), for a number of days; the token is shown once with
// setup instructions; connections can be revoked, and each one's tool calls are listed.
// Track C: each connection reads up to a column label (columns above it reach the agent
// masked) and has a daily read budget; its usage today is shown against that budget.

import { appPath, withBase } from "./base";
import { api, needsStepUp, type AgentLimits, type SpaceListing } from "./api";
import { exposureApi, figuresApi, showAmount } from "./changesets";
import type { BudgetUsage, Direction, ExposureAction, ExposureBudget, ExposureKind } from "./protocol";
import type { AgentActivity, AgentConnection, AgentProposal, AgentReadUsage, Label } from "./types";
import { shortDay, shortStamp } from "./format";
import { LABELS, labelChip, labelName } from "./labels";
import { confirmDialog, el, formDialog, openModal, panelDialog, toast, toastError, wrong } from "./ui";
import { recordDialog, recordLine, trustApi } from "./trust";
import { selectBox } from "./shell/dropdown";

/** Run `f`; if the server asks the person to confirm it is them, ask for their password once and retry. */
export async function withStepUp<T>(f: () => Promise<T>): Promise<T> {
  try {
    return await f();
  } catch (e) {
    if (!needsStepUp(e)) throw e;
    const me = await api.me().catch(() => null);
    if (me?.user && !me.user.sign_in.includes("password")) {
      // Single sign-on: the identity provider asks the person to sign in again, then brings
      // them back here; they repeat the action.
      const ok = await confirmDialog("Confirm it is you", "This needs a recent sign-in. Your identity provider will ask you to sign in again, then bring you back here.", "Continue");
      if (ok) location.assign(withBase(`/api/auth/oidc/start?reauth=1&next=${encodeURIComponent(appPath() + location.search + location.hash)}`));
      throw e;
    }
    const ok = await formDialog("Confirm it is you", [
      { name: "password", label: "Password", type: "password", hint: "This needs a recent sign-in." },
    ], "Confirm", async (v) => {
      try { await api.reauth(v.password); return null; } catch (err) { return (err as Error).message; }
    });
    if (!ok) throw e;
    return await f();
  }
}

function when(ms?: number | null): string {
  return ms ? shortStamp(ms) : "never";
}

/** Bytes as people read them (1.5 MB). */
export function humanBytes(n: number): string {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let v = n, i = 0;
  while (v >= 1000 && i < units.length - 1) { v /= 1000; i++; }
  return i === 0 ? `${n} bytes` : `${v.toFixed(1)} ${units[i]}`;
}

/** A budget field's text as a limit: blank is the server's default (null), else a whole number. */
function limitOf(text: string, scale = 1): number | null | undefined {
  const t = text.trim();
  if (!t) return null;
  const n = Number(t);
  return Number.isFinite(n) && n >= 0 ? Math.round(n * scale) : undefined;
}

/** One budget line: used of budget, with a thin ledger bar. */
function meter(used: number, budget: number, fmt: (n: number) => string, what: string): HTMLElement {
  const share = budget > 0 ? Math.min(1, used / budget) : 0;
  const bar = el("span", { class: "usage-bar", "aria-hidden": "true" }, el("span", { class: `usage-fill${share >= 1 ? " usage-full" : ""}`, style: { width: `${Math.round(share * 100)}%` } }));
  return el("span", { class: "usage-line" }, bar, budget > 0 ? `${fmt(used)} of ${fmt(budget)} ${what}` : `${fmt(used)} ${what}, no limit`);
}

/** Today's reads of a connection against its budget. */
function usageView(u: AgentReadUsage): HTMLElement {
  return el("span", { class: "agent-usage", "aria-label": "Reads today" },
    el("span", { class: "eyebrow" }, u.exhausted ? "Read budget used up today" : "Read today (UTC)"),
    meter(u.rows, u.rows_budget, (n) => n.toLocaleString(), "rows"),
    meter(u.bytes, u.bytes_budget, humanBytes, ""));
}

/** Change what a connection may read: its label and its daily read budget. */
async function limitsDialog(c: AgentConnection, done: () => void): Promise<void> {
  await formDialog(`What “${c.name}” may read`, [
    { name: "label", label: "Highest column label it reads", type: "select", value: c.max_label, options: LABELS.map((l) => ({ value: l.value, label: `${l.name}: ${l.about}` })),
      hint: "Columns above it reach the agent masked, and its proposals may not use them. Raising it asks you to confirm it is you." },
    { name: "rows", label: "Rows per day", type: "number", value: c.read_rows_per_day === undefined ? "" : String(c.read_rows_per_day), hint: "Blank: the server's default. 0: no limit." },
    { name: "mb", label: "Megabytes per day", type: "number", value: c.read_bytes_per_day === undefined ? "" : String(c.read_bytes_per_day / 1e6), hint: "Blank: the server's default. 0: no limit." },
  ], "Save", async (v) => {
    const rows = limitOf(v.rows), bytes = limitOf(v.mb, 1e6);
    if (rows === undefined || bytes === undefined) return wrong(rows === undefined ? "rows" : "mb", "Budgets are whole numbers of 0 or more, or blank.");
    const limits: AgentLimits = { max_label: v.label as Label, read_rows_per_day: rows, read_bytes_per_day: bytes };
    try {
      await withStepUp(() => api.updateAgent(c.id, limits));
      toast(`“${c.name}” now reads up to ${labelName(v.label as Label).toLowerCase()} columns`, "success");
      done();
      return null;
    } catch (e) { return (e as Error).message; }
  });
}

// ------------------------------------------------------------- exposure budgets (track F)

/** The kind of a person's built-in assistant: an owner sees it here and can end it. */
const ASSISTANT = "assistant";

const KINDS: { value: ExposureKind; label: string }[] = [
  { value: "total", label: "A value of each change (an aggregate over its rows)" },
  { value: "per_key", label: "A move per key (each key has the limit)" },
  { value: "figure", label: "The move of a key figure" },
];
const DIRECTIONS: { value: Direction; label: string }[] = [
  { value: "increase", label: "Increases count" },
  { value: "decrease", label: "Decreases count" },
  { value: "both", label: "Both directions count" },
];
const ACTIONS: { value: ExposureAction; label: string }[] = [
  { value: "refuse", label: "Refuse the proposal" },
  { value: "block_approval", label: "Record it, but block approval" },
];

function windowWords(days: number): string {
  return days === 1 ? "a day" : days === 7 ? "a week" : `${days} days`;
}

/** One budget's use as a ledger line: used of the limit in its window. */
function budgetMeter(u: BudgetUsage): HTMLElement {
  const b = u.budget;
  return meter(u.used, b.limit, (n) => showAmount(b.unit, n), `per ${windowWords(b.window_days)}${b.kind === "per_key" && u.keys[0] ? ` (most: ${u.keys[0].key})` : ""}`);
}

/** Under a connection: what its changes used of each budget. */
function exposureSummary(list: BudgetUsage[]): HTMLElement {
  return el("span", { class: "agent-usage", "aria-label": "Exposure budgets" },
    el("span", { class: "eyebrow" }, "Exposure"),
    ...list.slice(0, 3).map((u) => el("span", { class: "usage-line" }, el("span", {}, u.budget.name), budgetMeter(u))),
    list.length > 3 ? el("span", { class: "muted" }, `and ${list.length - 3} more`) : null);
}

/** The form for one budget; resolves with it, or null when cancelled. */
async function budgetForm(c: AgentConnection, workbooks: { id: string; name: string }[], existing: ExposureBudget | null, save: (b: ExposureBudget) => Promise<void>): Promise<boolean> {
  const scoped = workbooks.filter((w) => !c.workbooks || c.workbooks.includes(w.id));
  const v = await formDialog(existing ? `Change “${existing.name}”` : `New exposure budget for “${c.name}”`, [
    { name: "name", label: "Name", value: existing?.name ?? "", placeholder: "e.g. Inventory added per week" },
    { name: "workbook", label: "Workbook", type: "select", value: existing?.workbook ?? scoped[0]?.id, options: scoped.map((w) => ({ value: w.id, label: w.name })) },
    { name: "kind", label: "Measures", type: "select", value: existing?.kind ?? "total", options: KINDS },
    { name: "table", label: "Table (value or per key)", value: existing?.table ?? "", placeholder: "e.g. stock" },
    { name: "expr", label: "Expression over old and new rows", type: "textarea", mono: true, value: existing?.expr ?? "",
      placeholder: "sum((coalesce(new.qty, 0) - coalesce(old.qty, 0)) * coalesce(new.unit_cost, old.unit_cost))",
      hint: "old is a row before the change (empty for added rows), new a row after it (empty for deleted rows); stored columns only. A value is an aggregate such as sum(…); a move per key is a row expression such as new.price / old.price - 1." },
    { name: "key", label: "Key column (per key)", value: existing?.key ?? "", placeholder: "e.g. sku" },
    { name: "figure", label: "Key figure (its name)", value: existing?.figure ?? "", hint: "For a budget on a key figure's move." },
    { name: "direction", label: "Counts", type: "select", value: existing?.direction ?? "increase", options: DIRECTIONS },
    { name: "limit", label: "Limit", type: "number", value: existing ? String(existing.limit) : "" },
    { name: "window", label: "Window in days", type: "number", value: String(existing?.window_days ?? 7) },
    { name: "unit", label: "Unit (optional)", value: existing?.unit ?? "", placeholder: "$, units, %" },
    { name: "action", label: "Past the limit", type: "select", value: existing?.action ?? "refuse", options: ACTIONS },
  ], existing ? "Save" : "Add budget", async (vals) => {
    const limit = Number(vals.limit), window = Number(vals.window);
    if (!Number.isFinite(limit) || limit <= 0) return wrong("limit", "The limit is a number above 0.");
    if (!Number.isInteger(window) || window < 1 || window > 366) return wrong("window", "The window is 1 to 366 days.");
    let figure = vals.figure.trim();
    if (vals.kind === "figure" && figure) {
      // People name the figure; the server keeps its id.
      const found = (await figuresApi.list(vals.workbook).catch(() => [])).find((f) => f.id === figure || f.name.toLowerCase() === figure.toLowerCase());
      if (!found) return wrong("figure", `There is no key figure named “${figure}” in that workbook. Pin it under Checks and locks first.`);
      figure = found.id;
    }
    const b: ExposureBudget = {
      id: existing?.id ?? "", name: vals.name.trim(), workbook: vals.workbook, kind: vals.kind as ExposureKind, table: vals.table.trim(), expr: vals.expr.trim(),
      ...(vals.key.trim() ? { key: vals.key.trim() } : {}), figure, direction: vals.direction as Direction, limit, window_days: window, action: vals.action as ExposureAction, unit: vals.unit.trim(),
    };
    try { await save(b); return null; } catch (e) { return (e as Error).message; }
  });
  return v !== null;
}

/** "Exposure": an agent connection's rolling limits on what its changes may move. */
function exposureDialog(c: AgentConnection, workbooks: { id: string; name: string }[], done: () => void): void {
  panelDialog(`Exposure budgets · ${c.name}`, async (body) => {
    const draw = async () => {
      const list = await exposureApi.get(c.id);
      const budgets = list.map((u) => u.budget);
      const put = async (next: ExposureBudget[]) => {
        const out = await withStepUp(() => exposureApi.put(c.id, next));
        toast(`Saved${out.receipt ? `; receipt #${out.receipt.seq}` : ""}`, "success");
        done();
      };
      const wbName = (id: string) => workbooks.find((w) => w.id === id)?.name ?? id;
      const rows = list.map((u, i) => {
        const b = u.budget;
        const what = b.kind === "figure" ? "the move of a key figure" : b.kind === "per_key" ? `moves of ${b.table} per ${b.key ?? "key"}` : `changes to ${b.table}`;
        return el("li", { class: "control-row budget-row" },
          el("div", { class: "control-main" },
            el("strong", {}, b.name),
            el("span", { class: "muted check-detail" }, `${wbName(b.workbook)} · ${what} · ${DIRECTIONS.find((d) => d.value === b.direction)?.label.toLowerCase()} · ${b.action === "refuse" ? "past the limit, proposals are refused" : "past the limit, approval is blocked"}`),
            b.expr ? el("code", { class: "premise-what mono" }, b.expr) : null,
            budgetMeter(u),
            el("span", { class: "muted check-detail" }, `${u.changesets} pending or applied change${u.changesets === 1 ? "" : "s"} in the window`)),
          el("div", { class: "control-actions" },
            el("button", { class: "btn btn-small", type: "button", onclick: async () => {
              if (await budgetForm(c, workbooks, b, (nb) => put(budgets.map((x, k) => (k === i ? nb : x))))) await draw();
            } }, "Change…"),
            el("button", { class: "btn btn-small", type: "button", onclick: async () => {
              if (await confirmDialog(`Remove “${b.name}”?`, "Changes of this connection stop counting against it. The removal leaves a receipt.", "Remove", () => put(budgets.filter((_, k) => k !== i)))) await draw();
            } }, "Remove")));
      });
      body.replaceChildren(
        rows.length ? el("ul", { class: "control-list" }, ...rows) : el("p", { class: "muted" }, "No exposure budgets yet."),
        el("div", { class: "dialog-actions share-actions" },
          el("button", { class: "btn", type: "button", onclick: async () => { if (await budgetForm(c, workbooks, null, (nb) => put([...budgets, nb]))) await draw(); } }, "Add a budget…")));
    };
    await draw();
  }, { lede: "Rolling limits, in business terms, on what this agent's changes may move: every pending and applied changeset counts, so splitting a change does not help. Rejected, withdrawn, stale and reverted changes give their share back." });
}

function setup(token: string): HTMLElement {
  const origin = location.origin;
  const http = `${origin}/mcp`;
  const claudeCode = `claude mcp add --transport http alephgrid ${http} --header "Authorization: Bearer ${token}"`;
  const desktop = JSON.stringify({ mcpServers: { alephgrid: { command: "alephgrid", args: ["mcp", "--url", origin], env: { ALEPHGRID_AGENT_TOKEN: token } } } }, null, 2);
  const copyable = (label: string, text: string, multiline = false) => {
    const box = multiline
      ? el("textarea", { readonly: true, class: "mono agent-setup-text", rows: 7, "aria-label": label }, text) as HTMLTextAreaElement
      : el("input", { readonly: true, class: "mono", value: text, "aria-label": label }) as HTMLInputElement;
    const copy = el("button", { class: "btn btn-small", type: "button", onclick: async () => {
      try { await navigator.clipboard.writeText(text); toast("Copied"); } catch { box.select(); }
    } }, "Copy");
    return el("div", { class: "agent-setup-item" }, el("span", { class: "agent-setup-label" }, label), el("div", { class: "agent-setup-row" }, box, copy));
  };
  return el("div", { class: "token-secret agent-setup", role: "status" },
    el("p", {}, el("strong", {}, "Copy the token now. It is not shown again. "), "Use it with any MCP client:"),
    copyable("Token", token),
    copyable("Streamable HTTP endpoint", http),
    copyable("Claude Code", claudeCode),
    copyable("Claude Desktop and other stdio clients (config)", desktop, true),
    el("p", { class: "dialog-lede" }, "The stdio form runs “alephgrid mcp”, which forwards to this server; the alephgrid program must be on the client's path."));
}

function activityDialog(c: AgentConnection): void {
  const body = el("div", { class: "agent-activity" }, el("p", { class: "muted" }, "Loading…"));
  const close = el("button", { class: "btn", type: "button" }, "Close");
  const dialog = el("div", { class: "dialog wide" }, el("h2", {}, `Activity of “${c.name}”`),
    el("p", { class: "dialog-lede" }, "Every tool call, newest first: what the agent asked for, the rows it got and the result handle, or the error."),
    body, el("div", { class: "dialog-actions" }, close));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  close.focus();
  api.agentActivity(c.id).then((list: AgentActivity[]) => {
    if (!list.length) { body.replaceChildren(el("p", { class: "muted" }, "No calls yet.")); return; }
    const rows = list.map((a) => {
      const d = a.detail as Record<string, unknown>;
      const what = (d.sql ?? d.table ?? d.sheet ?? d.query ?? d.analysis ?? d.handle ?? "") as string;
      const outcome = a.ok ? [d.rows_in_result !== undefined ? `${d.rows_in_result} rows` : "", d.truncated ? "truncated" : "", d.revision !== undefined ? `revision ${d.revision}` : ""].filter(Boolean).join(" · ") : String(d.error ?? "failed");
      return el("tr", {},
        el("td", {}, shortStamp(a.at_ms)),
        el("td", {}, a.tool),
        el("td", { class: "mono agent-what" }, what),
        el("td", { class: a.ok ? "" : "agent-failed" }, outcome));
    });
    body.replaceChildren(el("table", { class: "result-table" },
      el("caption", { class: "sr-only" }, "Tool calls"),
      el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "When"), el("th", { scope: "col" }, "Tool"), el("th", { scope: "col" }, "Asked for"), el("th", { scope: "col" }, "Outcome"))),
      el("tbody", {}, ...rows)));
  }).catch((e) => body.replaceChildren(el("p", { class: "dialog-error" }, (e as Error).message)));
}

/** M.06: changes an agent asked for; a person approves (written as their change) or rejects. */
function proposalsDialog(c: AgentConnection, workbooks: { id: string; name: string }[], onChange: () => void): void {
  const body = el("div", { "data-errors": true });
  const close = el("button", { class: "btn", type: "button" }, "Close");
  const dialog = el("div", { class: "dialog wide" }, el("h2", {}, `Proposals of “${c.name}”`),
    el("p", { class: "dialog-lede" }, "Queries the agent asked to save. Nothing is saved until you approve; approving saves it in the workbook as your change, noted as proposed by the agent."),
    body, el("div", { class: "dialog-actions" }, close));
  const modal = openModal(dialog, () => { modal.close(); onChange(); });
  close.addEventListener("click", () => { modal.close(); onChange(); });
  const render = async () => {
    let list: AgentProposal[] = [];
    try { list = await api.agentProposals(c.id); } catch (e) { body.replaceChildren(el("p", { class: "dialog-error" }, (e as Error).message)); return; }
    if (!list.length) { body.replaceChildren(el("p", { class: "muted" }, "No proposals yet.")); return; }
    body.replaceChildren(...list.map((p) => {
      const payload = p.payload as { sql?: string };
      const decide = (approve: boolean) => async () => {
        try { await withStepUp(() => api.decideProposal(c.id, p.id, approve)); toast(approve ? `Saved “${p.name}”` : "Rejected", approve ? "success" : "info"); await render(); }
        catch (e) { toastError(e, body); }
      };
      return el("section", { class: "proposal", "aria-label": `Proposal ${p.name}` },
        el("div", { class: "proposal-head" }, el("strong", {}, p.name),
          el("span", { class: "muted" }, ` · ${workbooks.find((w) => w.id === p.workbook)?.name ?? p.workbook} · ${shortStamp(p.created_at)} · ${p.status}`)),
        el("pre", { class: "mono proposal-sql" }, payload.sql ?? ""),
        p.status === "pending" ? el("div", { class: "dialog-actions share-actions" },
          el("button", { class: "btn btn-primary btn-small", type: "button", "aria-label": `Approve ${p.name}`, onclick: decide(true) }, "Approve and save"),
          el("button", { class: "btn btn-small", type: "button", "aria-label": `Reject ${p.name}`, onclick: decide(false) }, "Reject")) : null);
    }));
  };
  void render();
  close.focus();
}

/** The agent connections of one space, with a form for a new one. */
export function agentsDialog(space: SpaceListing, workbooks: { id: string; name: string }[]): void {
  const list = el("div", { class: "member-table", role: "table", "aria-label": "Agent connections" });
  const fresh = el("div", {});
  const name = el("input", { placeholder: "e.g. Claude on my laptop", "aria-label": "Connection name", required: true }) as HTMLInputElement;
  const days = el("input", { type: "number", min: 1, max: 366, value: "30", "aria-label": "Days valid" }) as HTMLInputElement;
  const maxLabel = selectBox({ "aria-label": "Highest column label it reads" }, ...LABELS.map((l) => el("option", { value: l.value }, l.name)));
  maxLabel.value = "internal";
  const rowsBudget = el("input", { type: "number", min: 0, placeholder: "server default", "aria-label": "Rows per day" }) as HTMLInputElement;
  const mbBudget = el("input", { type: "number", min: 0, placeholder: "server default", "aria-label": "Megabytes per day" }) as HTMLInputElement;
  const scope = selectBox({ "aria-label": "Workbooks it may read" },
    el("option", { value: "all" }, "Every workbook in this space"), el("option", { value: "some" }, "Only these workbooks…"));
  const boxes = workbooks.map((w) => ({ w, box: el("input", { type: "checkbox", "aria-label": w.name }) as HTMLInputElement }));
  const picks = el("div", { class: "pick-list", hidden: true, role: "group", "aria-label": "Workbooks" },
    ...(boxes.length ? boxes.map(({ w, box }) => el("label", { class: "pick-item" }, box, w.name)) : [el("p", { class: "muted" }, "No workbooks in this space yet.")]));
  scope.addEventListener("change", () => { picks.hidden = scope.value !== "some"; });
  const error = el("div", { class: "dialog-error", role: "alert" });
  const create = el("button", { class: "btn btn-primary", type: "submit" }, "Create connection");
  const form = el("form", { class: "agent-form" },
    el("label", { class: "field" }, el("span", {}, "Name"), name),
    el("label", { class: "field" }, el("span", {}, "Can read"), scope), picks,
    el("label", { class: "field" }, el("span", {}, "Days valid"), days),
    el("label", { class: "field" }, el("span", {}, "Reads columns up to"), maxLabel),
    el("p", { class: "muted field-hint" }, "Columns labelled above this reach the agent masked: empty, a hash or their last 4 characters. Editors label columns from a table's column menu."),
    el("div", { class: "field-row" },
      el("label", { class: "field" }, el("span", {}, "Rows per day"), rowsBudget),
      el("label", { class: "field" }, el("span", {}, "Megabytes per day"), mbBudget)),
    el("div", { class: "dialog-actions" }, create)) as HTMLFormElement;

  const render = async () => {
    let all: AgentConnection[] = [];
    try { all = (await api.agentsAndAssistants()).filter((c) => c.space_id === space.id && !(c.kind === ASSISTANT && c.revoked_at)); } catch (e) { error.textContent = (e as Error).message; }
    const label = (c: AgentConnection) => c.workbooks ? c.workbooks.map((id) => workbooks.find((w) => w.id === id)?.name ?? id).join(", ") : "every workbook";
    const usageCells = new Map<string, HTMLElement>();
    list.replaceChildren(...(all.length ? all.map((c) => el("div", { class: "member-row agent-row", role: "row" },
      el("span", { role: "cell", class: "agent-main" }, el("strong", { class: "agent-name" }, c.name),
        el("span", { class: "muted agent-scope" }, c.on_behalf_of ? "Acts for its creator" : "Not tied to a person",
          ` · ${c.scopes.includes("propose") ? "reads and proposes changes to" : "reads"} ${label(c)}`),
        el("span", { class: "agent-label" }, "Columns up to ", labelChip(c.max_label)),
        (() => { const cell = el("span", { class: "agent-usage-cell" }); usageCells.set(c.id, cell); return cell; })()),
      el("span", { role: "cell", class: "muted agent-when" },
        c.revoked_at ? "Access revoked" : c.suspended_reason ? `Suspended (${c.suspended_reason.replace(/_/g, " ")})` : c.expires_at < Date.now() ? "Expired" : `Valid until ${shortDay(c.expires_at)}`,
        ` · last used ${when(c.last_used)}`),
      el("span", { role: "cell", class: "agent-actions" },
        el("button", { class: "btn btn-small", type: "button", "aria-label": `Activity of ${c.name}`, onclick: () => activityDialog(c) }, "Activity"),
        el("button", { class: "btn btn-small", type: "button", "aria-label": `Record of ${c.name}`, title: "How often its changes were kept", onclick: () => recordDialog(c.name, c.id, workbooks) }, "Record"),
        el("button", { class: "btn btn-small", type: "button", "aria-label": `Proposals of ${c.name}`, onclick: () => proposalsDialog(c, workbooks, () => void render()) }, "Proposals"),
        c.revoked_at || c.kind === ASSISTANT ? null : el("button", { class: "btn btn-small", type: "button", "aria-label": `Limits of ${c.name}`, title: `What ${c.name} may read`, onclick: () => void limitsDialog(c, () => void render()) }, "Limits"),
        c.revoked_at || c.kind === ASSISTANT || !c.scopes.includes("propose") ? null : el("button", { class: "btn btn-small", type: "button", "aria-label": `Exposure budgets of ${c.name}`, title: `What ${c.name}'s changes may move`, onclick: () => exposureDialog(c, workbooks, () => void render()) }, "Exposure"),
        c.revoked_at ? null : el("button", { class: "btn btn-small", type: "button", "aria-label": `Revoke ${c.name}`, onclick: async () => {
          if (!(await confirmDialog(`Revoke “${c.name}”?`, c.kind === ASSISTANT
            ? "This person’s assistant stops at once and stays ended in this workbook. To let everyone use it again, turn the assistant off and on in the workbook."
            : "The agent loses access at once, its results included.", "Revoke", () => api.revokeAgent(c.id)))) return;
          await render();
        } }, "Revoke"))))
      : [el("p", { class: "muted agents-empty" }, "No agent connections yet.", " Create one below; its token is shown once, with setup lines for Claude Code and other MCP clients.")]));
    // Today's reads against each live connection's budget, and its earned record (G2).
    for (const c of all.filter((x) => !x.revoked_at)) {
      api.agentUsage(c.id).then((u) => usageCells.get(c.id)?.prepend(usageView(u))).catch(() => {});
      // What its changes used of its exposure budgets.
      if (c.scopes.includes("propose")) exposureApi.get(c.id).then((list) => { if (list.length) usageCells.get(c.id)?.append(exposureSummary(list)); }).catch(() => {});
      trustApi.agent(c.id).then((r) => usageCells.get(c.id)?.append(recordLine(r))).catch(() => {});
    }
  };
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    const chosen = scope.value === "some" ? boxes.filter((b) => b.box.checked).map((b) => b.w.id) : null;
    if (chosen && !chosen.length) { error.textContent = "Choose at least one workbook."; return; }
    const rows = limitOf(rowsBudget.value), bytes = limitOf(mbBudget.value, 1e6);
    if (rows === undefined || bytes === undefined) { error.textContent = "Budgets are whole numbers of 0 or more, or blank."; return; }
    const limits: AgentLimits = { max_label: maxLabel.value as Label, ...(rows === null ? {} : { read_rows_per_day: rows }), ...(bytes === null ? {} : { read_bytes_per_day: bytes }) };
    try {
      const out = await api.createAgent(name.value.trim(), space.id, chosen, Number(days.value), limits);
      fresh.replaceChildren(setup(out.secret));
      name.value = "";
      rowsBudget.value = "";
      mbBudget.value = "";
      await render();
    } catch (err) { error.textContent = (err as Error).message; }
  });
  const headless = el("button", { class: "btn", type: "button", onclick: () => headlessDialog(space, () => void render(), (n) => fresh.replaceChildren(n)) }, "Headless agent…");
  const close = el("button", { class: "btn", type: "button" }, "Close");
  const dialog = el("div", { class: "dialog wide agents-dialog" },
    el("h2", {}, `Agent connections · ${space.name}`),
    el("p", { class: "dialog-lede" }, "An agent, an MCP client such as Claude, reads the workbooks here and changes them within limits. Unless a workbook is set otherwise, small changes apply at once and can be undone; deletions and large overwrites wait in Review until a person signs them off. Columns labelled above a connection's label reach it masked, and each connection has a daily read budget. What the agent reads goes to its model provider, under that provider's terms."),
    fresh, list,
    el("section", { class: "agents-new", "aria-label": "New connection" }, el("h3", {}, "New connection"), form, error),
    el("div", { class: "dialog-actions" }, headless, close));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  void render();
  name.focus();
}

/**
 * A headless agent (CI job, worker): the person pastes the client's public key; the client
 * signs a short assertion for each 1-hour access token. No secret is shown or stored.
 */
async function headlessDialog(space: SpaceListing, done: () => void, show: (n: HTMLElement) => void): Promise<void> {
  await formDialog("Headless agent", [
    { name: "name", label: "Name", hint: "e.g. Nightly reconciliation job" },
    { name: "jwk", label: "Public key (JWK)", hint: "Ed25519 ({\"kty\":\"OKP\",\"crv\":\"Ed25519\",\"x\":…}) or P-256. Never paste the private key." },
    { name: "days", label: "Days valid", type: "number", value: "90" },
    { name: "propose", label: "May propose changes (yes/no)", value: "no" },
    { name: "dpop", label: "Require key-bound tokens (yes/no)", value: "no", hint: "The agent then proves it holds the key with each token request and each call: a DPoP proof (RFC 9449) or a signed request (RFC 9421). A stolen token is useless without its key." },
  ], "Create", async (v) => {
    let jwk: unknown;
    try { jwk = JSON.parse(v.jwk); } catch { return wrong("jwk", "The public key must be a JSON object (a JWK)."); }
    try {
      const out = await withStepUp(() => api.createKeyClient({
        name: v.name.trim(), space: space.id, days: Number(v.days) || 90, jwk,
        scopes: /^y/i.test(v.propose.trim()) ? ["read", "propose"] : ["read"],
        dpop: /^y/i.test(v.dpop.trim()),
      }));
      const origin = location.origin;
      show(el("div", { class: "token-secret agent-setup", role: "status" },
        el("p", {}, el("strong", {}, `Client id: ${out.client_id}`), ` (signs with ${out.alg})`),
        el("p", { class: "dialog-lede" }, `The agent posts grant_type=client_credentials to ${origin}/oauth/token with client_assertion_type=urn:ietf:params:oauth:client-assertion-type:jwt-bearer, a client_assertion JWT (iss = sub = the client id, aud = ${origin}, exp within 5 minutes, a fresh jti) and resource=${origin}/mcp.${out.dpop ? " Every token request and /mcp call also carries a DPoP proof (Authorization: DPoP …) or an HTTP message signature by the same key." : ""} See docs/MCP.md.`)));
      done();
      return null;
    } catch (err) { return (err as Error).message; }
  });
}
