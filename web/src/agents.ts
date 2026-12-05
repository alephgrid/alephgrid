// M.07: Agent connections. An owner gives an MCP client read-only access to a space's
// workbooks (all of them, or some), for a number of days; the token is shown once with
// setup instructions; connections can be revoked, and each one's tool calls are listed.

import { appPath, withBase } from "./base";
import { api, needsStepUp, type SpaceListing } from "./api";
import type { AgentActivity, AgentConnection, AgentProposal } from "./types";
import { confirmDialog, el, formDialog, openModal, toast, toastError } from "./ui";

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
      const ok = await confirmDialog("Confirm it is you", "Deciding on agent changes needs a recent sign-in. Your identity provider will ask you to sign in again, then bring you back here.", "Continue");
      if (ok) location.assign(withBase(`/api/auth/oidc/start?reauth=1&next=${encodeURIComponent(appPath() + location.search + location.hash)}`));
      throw e;
    }
    const ok = await formDialog("Confirm it is you", [
      { name: "password", label: "Password", type: "password", hint: "Deciding on agent proposals needs a recent sign-in." },
    ], "Confirm", async (v) => {
      try { await api.reauth(v.password); return null; } catch (err) { return (err as Error).message; }
    });
    if (!ok) throw e;
    return await f();
  }
}

function when(ms?: number | null): string {
  return ms ? new Date(ms).toLocaleString() : "never";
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
    el("p", {}, el("strong", {}, "Copy the token now; it is not shown again. "), "Use it with any MCP client:"),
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
        el("td", {}, new Date(a.at_ms).toLocaleString()),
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
          el("span", { class: "muted" }, ` · ${workbooks.find((w) => w.id === p.workbook)?.name ?? p.workbook} · ${new Date(p.created_at).toLocaleString()} · ${p.status}`)),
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
  const scope = el("select", { "aria-label": "Workbooks it may read" },
    el("option", { value: "all" }, "Every workbook in this space"), el("option", { value: "some" }, "Only these workbooks…")) as HTMLSelectElement;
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
    el("div", { class: "dialog-actions" }, create)) as HTMLFormElement;

  const render = async () => {
    let all: AgentConnection[] = [];
    try { all = (await api.agents()).filter((c) => c.space_id === space.id); } catch (e) { error.textContent = (e as Error).message; }
    const label = (c: AgentConnection) => c.workbooks ? c.workbooks.map((id) => workbooks.find((w) => w.id === id)?.name ?? id).join(", ") : "every workbook";
    list.replaceChildren(...(all.length ? all.map((c) => el("div", { class: "member-row agent-row", role: "row" },
      el("span", { role: "cell" }, el("strong", {}, c.name),
        el("span", { class: "muted agent-scope" }, ` ${c.scopes.includes("propose") ? "reads and proposes changes to" : "reads"} ${label(c)}`),
        el("span", { class: "muted agent-scope" }, c.on_behalf_of ? " · acts for its creator" : " · not tied to a person")),
      el("span", { role: "cell", class: "muted" }, c.revoked_at ? "revoked" : c.suspended_reason ? `suspended (${c.suspended_reason.replace(/_/g, " ")})` : c.expires_at < Date.now() ? "expired" : `until ${new Date(c.expires_at).toLocaleDateString()}`),
      el("span", { role: "cell", class: "muted" }, `last used ${when(c.last_used)}`),
      el("span", { role: "cell", class: "agent-actions" },
        el("button", { class: "btn btn-small", type: "button", "aria-label": `Activity of ${c.name}`, onclick: () => activityDialog(c) }, "Activity"),
        el("button", { class: "btn btn-small", type: "button", "aria-label": `Proposals of ${c.name}`, onclick: () => proposalsDialog(c, workbooks, () => void render()) }, "Proposals"),
        c.revoked_at ? null : el("button", { class: "btn btn-small", type: "button", "aria-label": `Revoke ${c.name}`, onclick: async () => {
          if (!(await confirmDialog(`Revoke “${c.name}”?`, "The agent loses access at once, its results included.", "Revoke", () => api.revokeAgent(c.id)))) return;
          await render();
        } }, "Revoke"))))
      : [el("p", { class: "muted" }, "No agent connections yet.")]));
  };
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    const chosen = scope.value === "some" ? boxes.filter((b) => b.box.checked).map((b) => b.w.id) : null;
    if (chosen && !chosen.length) { error.textContent = "Choose at least one workbook."; return; }
    try {
      const out = await api.createAgent(name.value.trim(), space.id, chosen, Number(days.value));
      fresh.replaceChildren(setup(out.secret));
      name.value = "";
      await render();
    } catch (err) { error.textContent = (err as Error).message; }
  });
  const headless = el("button", { class: "btn", type: "button", onclick: () => headlessDialog(space, () => void render(), (n) => fresh.replaceChildren(n)) }, "Headless agent…");
  const close = el("button", { class: "btn", type: "button" }, "Close");
  const dialog = el("div", { class: "dialog wide agents-dialog" },
    el("h2", {}, `Agent connections · ${space.name}`),
    el("p", { class: "dialog-lede" }, "Let an AI agent (an MCP client such as Claude) read workbooks here: discover tables, run read-only queries and analyses, with every result pinned to a receipt. Connections cannot change anything themselves: an agent may propose a saved query, which is saved only when you approve it. What the agent reads goes to its model provider, under that provider's terms."),
    fresh, list, el("h3", {}, "New connection"), form, error,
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
    { name: "dpop", label: "Require DPoP-bound tokens (yes/no)", value: "no", hint: "The agent then sends a DPoP proof (RFC 9449) with each token request and each call; a stolen token is useless without its key." },
  ], "Create", async (v) => {
    let jwk: unknown;
    try { jwk = JSON.parse(v.jwk); } catch { return "The public key must be a JSON object (a JWK)."; }
    try {
      const out = await withStepUp(() => api.createKeyClient({
        name: v.name.trim(), space: space.id, days: Number(v.days) || 90, jwk,
        scopes: /^y/i.test(v.propose.trim()) ? ["read", "propose"] : ["read"],
        dpop: /^y/i.test(v.dpop.trim()),
      }));
      const origin = location.origin;
      show(el("div", { class: "token-secret agent-setup", role: "status" },
        el("p", {}, el("strong", {}, `Client id: ${out.client_id}`), ` (signs with ${out.alg})`),
        el("p", { class: "dialog-lede" }, `The agent posts grant_type=client_credentials to ${origin}/oauth/token with client_assertion_type=urn:ietf:params:oauth:client-assertion-type:jwt-bearer, a client_assertion JWT (iss = sub = the client id, aud = ${origin}, exp within 5 minutes, a fresh jti) and resource=${origin}/mcp.${out.dpop ? " Every token request and /mcp call also carries a DPoP proof signed by the same key (Authorization: DPoP …)." : ""} See docs/MCP.md.`)));
      done();
      return null;
    } catch (err) { return (err as Error).message; }
  });
}
