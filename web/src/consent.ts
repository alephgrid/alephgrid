// OAuth consent (backlog EA.6.5): a remote agent client (claude.ai, ChatGPT, another MCP
// client) asks to act for you. You see who asks, where it sends you back, the space, the
// scopes, and that it can never approve changes. Always shown; nothing is remembered.

import { api, http } from "./api";
import { el } from "./ui";

type RequestInfo = { client: string; client_id: string; redirect_host: string; scopes: string[]; verified: boolean };

export async function consentPage(app: HTMLElement, request: string): Promise<void> {
  let info: RequestInfo;
  try {
    info = await http<RequestInfo>("GET", `/api/oauth/requests/${encodeURIComponent(request)}`);
  } catch (e) {
    app.replaceChildren(el("div", { class: "auth-page" }, el("h1", {}, "Connect an agent"), el("p", { class: "dialog-error" }, (e as Error).message)));
    return;
  }
  const spaces = (await api.spaces()).filter((s) => s.role === "owner");
  const space = el("select", { "aria-label": "Space" }, ...spaces.map((s) => el("option", { value: s.id }, s.name)));
  const propose = el("input", { type: "checkbox", checked: info.scopes.includes("propose"), disabled: !info.scopes.includes("propose") });
  const error = el("p", { class: "dialog-error", role: "alert" });
  const answer = async (approve: boolean) => {
    try {
      const r = await http<{ redirect: string }>("POST", "/api/oauth/consent", {
        request, approve, space: space.value, scopes: (propose as HTMLInputElement).checked ? ["read", "propose"] : ["read"],
      });
      location.assign(r.redirect);
    } catch (e) { error.textContent = (e as Error).message; }
  };
  app.replaceChildren(el("div", { class: "auth-page consent-page" },
    el("h1", {}, `Connect “${info.client}”?`),
    info.verified ? null : el("p", { class: "muted" }, `Unverified client: ${info.client_id}`),
    el("p", {}, "After you answer, your browser goes back to ", el("strong", {}, info.redirect_host), "."),
    el("label", {}, "Workbooks of the space ", space),
    el("ul", {},
      el("li", {}, "It can read the workbooks of that space, as you can."),
      el("li", {}, el("label", {}, propose, " It can propose changes for a person to review.")),
      el("li", {}, el("strong", {}, "It can never approve or apply changes."))),
    spaces.length ? null : el("p", { class: "dialog-error" }, "You own no space; ask an owner to connect the agent."),
    error,
    el("div", { class: "dialog-actions" },
      el("button", { class: "btn btn-primary", type: "button", disabled: !spaces.length, onclick: () => void answer(true) }, "Allow"),
      el("button", { class: "btn", type: "button", onclick: () => void answer(false) }, "Deny"))));
}
