// Integrations of a space (docs/INTEGRATIONS.md): gateway hooks that turn an agent's writes
// into changesets before a tool runs. Owners set them up here; secrets are shown once.

import { api, http, seg, type SpaceListing } from "./api";
import type { AgentConnection } from "./types";
import { withStepUp } from "./agents";
import type { ApprovalChannels, ApprovalRequest, GatewayHook, HookAuth, HookRules, ReceiptFeed, TrustedIssuer } from "./protocol";
import { confirmDialog, el, formDialog, openModal, panelDialog, toast, toastError, wrong } from "./ui";
import { shortStamp } from "./format";

type Created<T> = { secret?: string; setup?: string } & T;

export const integrationsApi = {
  hooks: (space: string) => http<GatewayHook[]>("GET", `/api/spaces/${seg(space)}/hooks`),
  createHook: (space: string, body: { name: string; adapter: string; auth: HookAuth; cert_sha256?: string; secret?: string; rules: HookRules; days?: number }) =>
    http<Created<{ hook: GatewayHook }>>("POST", `/api/spaces/${seg(space)}/hooks`, body),
  updateHook: (space: string, id: string, rules: HookRules) => http<GatewayHook>("PUT", `/api/spaces/${seg(space)}/hooks/${seg(id)}`, { rules }),
  revokeHook: (space: string, id: string) => http<void>("DELETE", `/api/spaces/${seg(space)}/hooks/${seg(id)}`),
  feeds: () => http<ReceiptFeed[]>("GET", "/api/receipt-feeds"),
  createFeed: (body: { name: string; space?: string; url?: string; from?: string }) =>
    http<{ feed: ReceiptFeed; token: string; signing_secret?: string }>("POST", "/api/receipt-feeds", body),
  revokeFeed: (id: string) => http<void>("DELETE", `/api/receipt-feeds/${seg(id)}`),
  issuers: (space: string) => http<TrustedIssuer[]>("GET", `/api/spaces/${seg(space)}/issuers`),
  trustIssuer: (space: string, body: { name: string; issuer: string; audience?: string; jwks_uri?: string }) => http<TrustedIssuer>("POST", `/api/spaces/${seg(space)}/issuers`, body),
  untrustIssuer: (space: string, id: string) => http<void>("DELETE", `/api/spaces/${seg(space)}/issuers/${seg(id)}`),
  addMapping: (space: string, id: string, body: { claims: Record<string, string>; connection?: string; new?: { name: string; scopes?: string[]; workbooks?: string[]; days?: number } }) =>
    http<TrustedIssuer>("POST", `/api/spaces/${seg(space)}/issuers/${seg(id)}/mappings`, body),
  removeMapping: (space: string, id: string, mapping: string) => http<void>("DELETE", `/api/spaces/${seg(space)}/issuers/${seg(id)}/mappings/${seg(mapping)}`),
  approvals: (space: string) => http<ApprovalChannels>("GET", `/api/spaces/${seg(space)}/approvals`),
  setApprovals: (space: string, body: { slack_url?: string; teams_url?: string; email: boolean; push: boolean; on_decided: boolean }) =>
    http<ApprovalChannels>("PUT", `/api/spaces/${seg(space)}/approvals`, body),
  requests: () => http<ApprovalRequest[]>("GET", "/api/approval-requests"),
  request: (id: string) => http<ApprovalRequest>("GET", `/api/approval-requests/${seg(id)}`),
  declineRequest: (id: string) => http<void>("POST", `/api/approval-requests/${seg(id)}/decline`),
};

/** Gateways a hook speaks for, with how each one authenticates. */
const GATEWAYS: { value: string; label: string; auth: HookAuth[] }[] = [
  { value: "wrap", label: "alephgrid wrap (any stdio MCP server)", auth: ["bearer"] },
  { value: "arcade", label: "Arcade (contextual access, pre-execution hook)", auth: ["bearer", "mtls"] },
  { value: "docker", label: "Docker MCP Gateway (before interceptor)", auth: ["bearer"] },
  { value: "obot", label: "Obot (webhook filter)", auth: ["hmac"] },
  { value: "contextforge", label: "ContextForge (external plugin, tool_pre_invoke)", auth: ["bearer", "mtls"] },
  { value: "agentcore", label: "AgentCore Gateway (REQUEST interceptor function)", auth: ["bearer"] },
  { value: "composio", label: "Composio (before_execute webhook)", auth: ["hmac"] },
  { value: "generic", label: "Any other gateway (Alephgrid's own shape)", auth: ["bearer", "hmac", "mtls"] },
];

const AUTH_WORDS: Record<HookAuth, string> = {
  bearer: "A secret the gateway sends (bearer)",
  hmac: "A signature of each request (shared secret)",
  mtls: "A client certificate (through your TLS proxy)",
};

/** A first set of rules for a workbook: SQL writes become changesets, reads run, the rest is refused. */
function starterRules(workbook: string): HookRules {
  return { allow_unmatched: false, rules: [
    { tool: "execute_sql", kind: "sql", workbook, sql_arg: "query" },
    { tool: "list_*", kind: "read" },
  ] };
}

function copyable(label: string, text: string): HTMLElement {
  const box = el("input", { readonly: true, class: "mono", value: text, "aria-label": label }) as HTMLInputElement;
  const copy = el("button", { class: "btn btn-small", type: "button", onclick: async () => {
    try { await navigator.clipboard.writeText(text); toast("Copied"); } catch { box.select(); }
  } }, "Copy");
  return el("div", { class: "agent-setup-item" }, el("span", { class: "agent-setup-label" }, label), el("div", { class: "agent-setup-row" }, box, copy));
}

/** Show what is shown once (a URL, a secret, setup words). */
function shownOnce(title: string, lede: string, items: [string, string][], note?: string): void {
  const close = el("button", { class: "btn btn-primary", type: "button" }, "Done");
  const dialog = el("div", { class: "dialog wide" }, el("h2", {}, title),
    el("div", { class: "token-secret agent-setup", role: "status" }, el("p", {}, el("strong", {}, lede)), ...items.map(([l, t]) => copyable(l, t))),
    note ? el("p", { class: "dialog-lede" }, note) : null,
    el("div", { class: "dialog-actions" }, close));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  close.focus();
}

function parseRules(text: string): HookRules | string {
  try {
    const v = JSON.parse(text) as HookRules;
    if (!v || !Array.isArray(v.rules)) return "Rules are {\"rules\": [...], \"allow_unmatched\": false}.";
    v.allow_unmatched = !!v.allow_unmatched;
    return v;
  } catch (e) {
    return `The rules are not JSON: ${(e as Error).message}`;
  }
}

async function newHook(space: SpaceListing, workbooks: { id: string; name: string }[], done: () => void): Promise<void> {
  const first = await formDialog("New gateway hook", [
    { name: "name", label: "Name", placeholder: "e.g. Production gateway" },
    { name: "adapter", label: "Gateway", type: "select", value: "arcade", options: GATEWAYS.map((g) => ({ value: g.value, label: g.label })) },
    { name: "workbook", label: "Workbook its changes go to", type: "select", value: workbooks[0]?.id, options: workbooks.map((w) => ({ value: w.id, label: w.name })),
      hint: "Link the source tables into this workbook under the names the tool uses; turn write-back on for them to write to the source on approval." },
  ], "Next", (v) => (v.name.trim() ? null : "Name the hook."));
  if (!first) return;
  const gateway = GATEWAYS.find((g) => g.value === first.adapter) ?? GATEWAYS[GATEWAYS.length - 1];
  await formDialog(`New hook: ${first.name}`, [
    { name: "auth", label: "How the gateway proves it is itself", type: "select", value: gateway.auth[0], options: gateway.auth.map((a) => ({ value: a, label: AUTH_WORDS[a] })) },
    { name: "secret", label: "The gateway's signing secret (if it makes one)", type: "password", hint: "Obot and Composio make the secret: paste it here. Otherwise leave it blank; one is made and shown once." },
    { name: "cert", label: "Client certificate SHA-256 (client certificate only)", mono: true, placeholder: "64 hex digits" },
    { name: "rules", label: "Rules (first match decides)", type: "textarea", mono: true, value: JSON.stringify(starterRules(first.workbook), null, 2),
      hint: "Kinds: read, deny, sql, append, update, delete. docs/INTEGRATIONS.md in the Alephgrid repository lists each gateway's tool names and arguments." },
    { name: "days", label: "Days its connection lasts", type: "number", value: "90" },
  ], "Make hook", async (v) => {
    const rules = parseRules(v.rules);
    if (typeof rules === "string") return rules;
    try {
      const out = await withStepUp(() => integrationsApi.createHook(space.id, {
        name: first.name.trim(), adapter: first.adapter, auth: v.auth as HookAuth, rules,
        cert_sha256: v.cert.trim() || undefined, secret: v.secret.trim() || undefined, days: Math.floor(Number(v.days) || 90),
      }));
      const items: [string, string][] = [["Hook URL", out.hook.url]];
      if (out.secret) items.push(["Secret", out.secret]);
      shownOnce("Gateway hook made", out.secret ? "Copy the secret now. It is not shown again." : "Set the gateway up with this URL.", items, out.setup);
      done();
      return null;
    } catch (e) { return (e as Error).message; }
  });
}

function hookRow(space: SpaceListing, h: GatewayHook, redraw: () => void): HTMLElement {
  const edit = el("button", { class: "btn btn-small", type: "button" }, "Rules…");
  edit.addEventListener("click", async () => {
    await formDialog(`Rules of “${h.name}”`, [
      { name: "rules", label: "Rules (first match decides)", type: "textarea", mono: true, value: JSON.stringify(h.rules, null, 2) },
    ], "Save", async (v) => {
      const rules = parseRules(v.rules);
      if (typeof rules === "string") return rules;
      try { await withStepUp(() => integrationsApi.updateHook(space.id, h.id, rules)); toast("Rules saved", "success"); redraw(); return null; } catch (e) { return (e as Error).message; }
    });
  });
  const revoke = el("button", { class: "btn btn-small btn-danger", type: "button" }, "Revoke");
  revoke.addEventListener("click", async () => {
    if (await confirmDialog(`Revoke “${h.name}”?`, "The gateway's calls are refused from now on, and its agent connection is revoked.", "Revoke", () => integrationsApi.revokeHook(space.id, h.id))) redraw();
  });
  return el("li", { class: "agent-row" },
    el("div", { class: "agent-main" },
      el("strong", {}, h.name),
      el("span", { class: "muted" }, ` · ${GATEWAYS.find((g) => g.value === h.adapter)?.label ?? h.adapter} · ${AUTH_WORDS[h.auth]}`),
      el("div", { class: "muted mono" }, h.url),
      el("div", { class: "muted" }, `${h.rules.rules.length} rule${h.rules.rules.length === 1 ? "" : "s"} · last call ${h.last_used ? shortStamp(h.last_used) : "never"}`)),
    el("div", { class: "agent-actions" }, edit, revoke));
}

async function hooksSection(space: SpaceListing, workbooks: { id: string; name: string }[], into: HTMLElement): Promise<void> {
  const draw = async () => {
    const list = await integrationsApi.hooks(space.id);
    const add = el("button", { class: "btn btn-primary", type: "button" }, "New gateway hook…");
    add.addEventListener("click", () => newHook(space, workbooks, () => { draw().catch((e) => toastError(e, into)); }));
    into.replaceChildren(
      el("h3", {}, "Gateway hooks"),
      el("p", { class: "muted" }, "A gateway in front of your agents asks Alephgrid before a tool runs. Reads go on; a write the rules map to this space becomes a changeset a person approves, and the agent is told “pending changeset”; anything else is refused."),
      list.length ? el("ul", { class: "agent-list" }, ...list.map((h) => hookRow(space, h, () => { draw().catch((e) => toastError(e, into)); })))
        : el("p", { class: "muted" }, "No gateway hooks yet."),
      el("div", { class: "dialog-actions share-actions" }, add));
  };
  await draw();
}

// ---------------------------------------------------------------- receipt feeds (item 21)

async function newFeed(space: SpaceListing, done: () => void): Promise<void> {
  await formDialog("New receipt feed", [
    { name: "name", label: "Name", placeholder: "e.g. Backup timeline" },
    { name: "url", label: "Push to (optional)", mono: true, placeholder: "https://backup.example.com/alephgrid/receipts",
      hint: "Batches are posted here as receipts are written, signed with a secret shown once. Leave blank to only pull with the token." },
    { name: "from", label: "Start from", type: "select", value: "now", options: [{ value: "now", label: "Receipts from now on" }, { value: "start", label: "Every receipt of this space so far" }] },
  ], "Make feed", async (v) => {
    if (!v.name.trim()) return "Name the feed.";
    try {
      const out = await withStepUp(() => integrationsApi.createFeed({ name: v.name.trim(), space: space.id, url: v.url.trim() || undefined, from: v.from }));
      const items: [string, string][] = [["Token (pull)", out.token], ["Pull URL", `${location.origin}/feeds/receipts`]];
      if (out.signing_secret) items.push(["Signing secret (push)", out.signing_secret]);
      shownOnce("Receipt feed made", "Copy these now. They are not shown again.", items,
        "Pull with GET /feeds/receipts?after=SEQ and Authorization: Bearer <token>. Pushed batches carry webhook-id, webhook-timestamp and webhook-signature (Standard Webhooks).");
      done();
      return null;
    } catch (e) { return (e as Error).message; }
  });
}

async function feedsSection(space: SpaceListing, into: HTMLElement): Promise<void> {
  const draw = async () => {
    const list = (await integrationsApi.feeds()).filter((f) => f.space_id === space.id);
    const add = el("button", { class: "btn btn-primary", type: "button" }, "New receipt feed…");
    add.addEventListener("click", () => newFeed(space, () => { draw().catch((e) => toastError(e, into)); }));
    into.replaceChildren(
      el("h3", {}, "Receipt feeds"),
      el("p", { class: "muted" }, "Backup and recovery tools read this space's receipts as their timeline of agent actions: every read, applied change and decision, each signed."),
      list.length ? el("ul", { class: "agent-list" }, ...list.map((f) => {
        const revoke = el("button", { class: "btn btn-small btn-danger", type: "button" }, "Revoke");
        revoke.addEventListener("click", async () => {
          if (await confirmDialog(`Revoke “${f.name}”?`, "Its token stops working and nothing more is pushed.", "Revoke", () => integrationsApi.revokeFeed(f.id))) draw().catch((e) => toastError(e, into));
        });
        const state = f.url
          ? (f.last_error ? `push failing (${f.failures}): ${f.last_error}` : `pushed up to receipt #${f.cursor}${f.last_attempt ? ` · ${shortStamp(f.last_attempt)}` : ""}`)
          : (f.last_pulled ? `last pulled ${shortStamp(f.last_pulled)}` : "not pulled yet");
        return el("li", { class: "agent-row" },
          el("div", { class: "agent-main" }, el("strong", {}, f.name), f.url ? el("div", { class: "muted mono" }, f.url) : null, el("div", { class: "muted" }, state)),
          el("div", { class: "agent-actions" }, revoke));
      })) : el("p", { class: "muted" }, "No receipt feeds yet."),
      el("div", { class: "dialog-actions share-actions" }, add));
  };
  await draw();
}

// ---------------------------------------------------------------- trusted issuers (item 17)

async function trustIssuer(space: SpaceListing, done: () => void): Promise<void> {
  await formDialog("Trust an identity issuer", [
    { name: "name", label: "Name", placeholder: "e.g. Company directory" },
    { name: "issuer", label: "Issuer URL", mono: true, placeholder: "https://login.example.com/tenant/v2.0",
      hint: "Exactly the iss of its tokens. Its keys are found through its OpenID or OAuth metadata." },
    { name: "audience", label: "Audience its tokens carry for this server", mono: true, placeholder: `${location.origin}/mcp`,
      hint: "Blank: this server's /mcp. For a directory, the application ID URI or client id you registered." },
    { name: "jwks", label: "Keys URL (only if it has no metadata)", mono: true, placeholder: "https://…/keys" },
  ], "Trust", async (v) => {
    if (!v.name.trim() || !v.issuer.trim()) return wrong(v.name.trim() ? "issuer" : "name", "Give a name and the issuer URL.");
    try {
      await withStepUp(() => integrationsApi.trustIssuer(space.id, { name: v.name.trim(), issuer: v.issuer.trim(), audience: v.audience.trim() || undefined, jwks_uri: v.jwks.trim() || undefined }));
      toast("Issuer trusted", "success");
      done();
      return null;
    } catch (e) { return (e as Error).message; }
  });
}

async function mapIdentity(space: SpaceListing, t: TrustedIssuer, workbooks: { id: string; name: string }[], done: () => void): Promise<void> {
  const agents = (await api.agents().catch(() => [] as AgentConnection[])).filter((c) => c.space_id === space.id && !c.revoked_at);
  await formDialog(`Map an identity from “${t.name}”`, [
    { name: "claim", label: "Claim", value: "sub", hint: "A claim that names the agent: sub, oid, azp, client_id, appid…" },
    { name: "value", label: "Value", mono: true },
    { name: "claim2", label: "Second claim (optional)", placeholder: "e.g. tid" },
    { name: "value2", label: "Its value", mono: true },
    { name: "connection", label: "Agent connection", type: "select", value: "new", options: [{ value: "new", label: "A new connection…" }, ...agents.map((c) => ({ value: c.id, label: c.name }))] },
    { name: "name", label: "New connection: name", placeholder: "e.g. Invoice agent" },
    { name: "scopes", label: "New connection: may", type: "select", value: "read propose", options: [{ value: "read", label: "Read" }, { value: "read propose", label: "Read and propose changes" }] },
    { name: "workbook", label: "New connection: workbooks", type: "select", value: "", options: [{ value: "", label: "Every workbook of the space" }, ...workbooks.map((w) => ({ value: w.id, label: w.name }))] },
    { name: "days", label: "New connection: days it lasts", type: "number", value: "90" },
  ], "Map", async (v) => {
    const claims: Record<string, string> = {};
    if (v.claim.trim() && v.value.trim()) claims[v.claim.trim()] = v.value.trim();
    if (v.claim2.trim() && v.value2.trim()) claims[v.claim2.trim()] = v.value2.trim();
    if (!Object.keys(claims).length) return wrong("value", "Name at least one claim and its value.");
    const body = v.connection === "new"
      ? { claims, new: { name: v.name.trim(), scopes: v.scopes.split(" "), workbooks: v.workbook ? [v.workbook] : undefined, days: Math.floor(Number(v.days) || 90) } }
      : { claims, connection: v.connection };
    if (v.connection === "new" && !v.name.trim()) return wrong("name", "Name the new connection.");
    try {
      await withStepUp(() => integrationsApi.addMapping(space.id, t.id, body));
      toast("Identity mapped", "success");
      done();
      return null;
    } catch (e) { return (e as Error).message; }
  });
}

async function issuersSection(space: SpaceListing, workbooks: { id: string; name: string }[], into: HTMLElement): Promise<void> {
  const draw = async () => {
    const list = await integrationsApi.issuers(space.id);
    const redraw = () => { draw().catch((e) => toastError(e, into)); };
    const add = el("button", { class: "btn btn-primary", type: "button" }, "Trust an issuer…");
    add.addEventListener("click", () => trustIssuer(space, redraw));
    into.replaceChildren(
      el("h3", {}, "Agent identities from other issuers"),
      el("p", { class: "muted" }, "An agent that already has a token from your identity provider exchanges it for an Alephgrid token (OAuth token exchange). Map its identity to an agent connection: the connection's scopes, labels and budgets apply."),
      list.length ? el("ul", { class: "agent-list" }, ...list.map((t) => {
        const map = el("button", { class: "btn btn-small", type: "button" }, "Map an identity…");
        map.addEventListener("click", () => mapIdentity(space, t, workbooks, redraw));
        const remove = el("button", { class: "btn btn-small btn-danger", type: "button" }, "Stop trusting");
        remove.addEventListener("click", async () => {
          if (await confirmDialog(`Stop trusting “${t.name}”?`, "Tokens agents got through it stop working at once. Their connections stay until you revoke them.", "Stop trusting", () => integrationsApi.untrustIssuer(space.id, t.id))) redraw();
        });
        return el("li", { class: "agent-row" },
          el("div", { class: "agent-main" },
            el("strong", {}, t.name), el("div", { class: "muted mono" }, t.issuer), el("div", { class: "muted" }, `Audience ${t.audience}`),
            t.mappings.length ? el("ul", { class: "check-list" }, ...t.mappings.map((m) => {
              const del = el("button", { class: "btn btn-small", type: "button" }, "Remove");
              del.addEventListener("click", async () => {
                if (await confirmDialog("Remove this mapping?", "Tokens it got stop working at once.", "Remove", () => integrationsApi.removeMapping(space.id, t.id, m.id))) redraw();
              });
              return el("li", { class: "check-line" }, el("span", { class: "mono" }, Object.entries(m.claims).map(([k, x]) => `${k} = ${x}`).join(", ")), el("span", {}, ` → ${m.connection_name}`), del);
            })) : el("p", { class: "muted" }, "No identities mapped yet.")),
          el("div", { class: "agent-actions" }, map, remove));
      })) : el("p", { class: "muted" }, "No trusted issuers yet."),
      el("div", { class: "dialog-actions share-actions" }, add));
  };
  await draw();
}

// ---------------------------------------------------------------- approval channels (item 19)

async function approvalsSection(space: SpaceListing, into: HTMLElement): Promise<void> {
  const draw = async () => {
    const c = await integrationsApi.approvals(space.id);
    const change = el("button", { class: "btn btn-primary", type: "button" }, "Change…");
    change.addEventListener("click", async () => {
      const v = await formDialog("Approval channels", [
        { name: "slack", label: "Slack incoming webhook URL", mono: true, placeholder: c.slack ? `set (${c.slack.host}); blank keeps it, “remove” removes it` : "https://hooks.slack.com/services/…" },
        { name: "teams", label: "Microsoft Teams webhook URL", mono: true, placeholder: c.teams ? `set (${c.teams.host}); blank keeps it, “remove” removes it` : "https://…" },
        { name: "email", label: "Email the people who decide", type: "select", value: c.email ? "yes" : "no", options: [{ value: "no", label: "No" }, { value: "yes", label: c.mail_relay ? "Yes" : "Yes (needs the server's mail relay)" }] },
        { name: "on_decided", label: "Also when a change is decided", type: "select", value: c.on_decided ? "yes" : "no", options: [{ value: "no", label: "No, only new proposals" }, { value: "yes", label: "Yes" }] },
        { name: "push", label: "Agents may ask a named person to approve now", type: "select", value: c.push ? "yes" : "no", options: [{ value: "no", label: "No" }, { value: "yes", label: "Yes (push approval)" }],
          hint: "The person gets an email and a request in the app; approving still happens on the review page, signed in." },
      ], "Save", async (vals) => {
        const url = (x: string) => (x.trim() === "" ? undefined : x.trim() === "remove" ? "" : x.trim());
        try {
          await withStepUp(() => integrationsApi.setApprovals(space.id, { slack_url: url(vals.slack), teams_url: url(vals.teams), email: vals.email === "yes", push: vals.push === "yes", on_decided: vals.on_decided === "yes" }));
          toast("Approval channels saved", "success");
          return null;
        } catch (e) { return (e as Error).message; }
      });
      if (v) draw().catch((e) => toastError(e, into));
    });
    const line = (label: string, on: boolean | string) => el("li", { class: "check-line" }, el("span", { class: `check-mark ${on ? "check-pass" : ""}` }, on ? "on" : "off"), el("span", {}, typeof on === "string" ? `${label}: ${on}` : label));
    into.replaceChildren(
      el("h3", {}, "Approvals where people are"),
      el("p", { class: "muted" }, "Notices carry the change's title, its workbook, row counts and a link to the review page; never rows. A link never approves: people sign in and decide on the review page."),
      el("ul", { class: "check-list" },
        line("Slack", c.slack ? c.slack.host : false), line("Microsoft Teams", c.teams ? c.teams.host : false),
        line("Email to the people who decide", c.email), line("Notices when decided too", c.on_decided), line("Push approval (an agent asks a named person)", c.push)),
      ...(space.role === "owner" ? [el("div", { class: "dialog-actions share-actions" }, change)] : []));
  };
  await draw();
}

/** `/approve/{id}`: a push approval request, as its person sees it. */
export async function approvalRequestPage(app: HTMLElement, id: string, navigate: (path: string) => void): Promise<void> {
  document.title = "Approval request · Alephgrid";
  const r = await integrationsApi.request(id);
  const open = el("button", { class: "btn btn-primary", type: "button", onclick: () => navigate(r.review_path) }, "Open the review");
  const decline = el("button", { class: "btn", type: "button" }, "Decline the request");
  decline.addEventListener("click", async () => {
    if (await confirmDialog("Decline this request?", "The agent is told you declined. The change stays pending for others to decide.", "Decline", () => integrationsApi.declineRequest(id))) {
      toast("Declined", "success");
      navigate("/");
    }
  });
  const waiting = r.status === "pending";
  app.replaceChildren(el("main", { class: "consent-page" },
    el("div", { class: "dialog" },
      el("h1", {}, "Approval request"),
      el("p", {}, `${r.agent} asks you to look at a change it proposed in “${r.workbook_name}”.`),
      r.binding_message ? el("p", {}, "It shows this code on its side: ", el("strong", { class: "mono" }, r.binding_message), ". Check it is the same before you go on.") : null,
      el("p", { class: "muted" }, waiting
        ? "Nothing has changed yet. Open the review to see the exact rows and approve or reject; deciding needs a recent sign-in or your passkey."
        : `This request is ${r.status}.`),
      el("div", { class: "dialog-actions" }, waiting ? decline : null, open))));
}

/** "Integrations…" in a space's menu (owners). */
export function integrationsDialog(space: SpaceListing, workbooks: { id: string; name: string }[]): void {
  panelDialog("Integrations", async (body) => {
    const hooks = el("section", { "aria-label": "Gateway hooks" });
    const feeds = el("section", { "aria-label": "Receipt feeds" });
    const issuers = el("section", { "aria-label": "Agent identities from other issuers" });
    const approvals = el("section", { "aria-label": "Approvals where people are" });
    body.replaceChildren(approvals, hooks, issuers, feeds);
    await Promise.all([
      approvalsSection(space, approvals).catch((e) => toastError(e, approvals)),
      hooksSection(space, workbooks, hooks).catch((e) => toastError(e, hooks)),
      issuersSection(space, workbooks, issuers).catch((e) => toastError(e, issuers)),
      feedsSection(space, feeds).catch((e) => toastError(e, feeds)),
    ]);
  }, { lede: `How agents and the tools around them work with “${space.name}”.` });
}
