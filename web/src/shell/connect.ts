// "Connect agent" without accounts: a small popover that makes a connection to this server and
// shows what to paste into an MCP client. A connection made here reads, and makes the changes that
// the server lets through (small ones that can be undone); the rest wait for a person.

import { api } from "../api";
import { BASE } from "../base";
import { mayDo, USUAL_WRITING } from "../agentwords";
import type { AgentWriting } from "../protocol";
import type { AgentConnection } from "../types";
import { icon } from "../icons";
import { closeMenu, el, toast, toastError } from "../ui";

const DAYS = 90;

interface Client {
  id: string;
  label: string;
  /** What to do, and what to paste (`key`: it needs one of ours; else the person signs in). */
  step: string;
  text: (address: string, token: string) => string;
  key: boolean;
  /** Said under the steps. */
  note?: string;
  /** The connection's name, when it is not the label. */
  name?: string;
}

/** Whether apps on the web can reach this server. */
const onTheWeb = () => location.protocol === "https:" && !/^(localhost|127\.|\[::1\]|10\.|192\.168\.)/.test(location.hostname);

const clients = (): Client[] => [
  { id: "claude-code", label: "Claude Code", key: true, step: "Run this once in a terminal:",
    text: (a, t) => `claude mcp add --transport http alephgrid ${a}/mcp --header "Authorization: Bearer ${t}"` },
  { id: "desktop", label: "Claude Desktop", key: true, step: "Add this to its settings file, then restart it:",
    text: (a, t) => JSON.stringify({ mcpServers: { alephgrid: { command: "alephgrid", args: ["mcp", "--url", a], env: { ALEPHGRID_AGENT_TOKEN: t } } } }, null, 2) },
  onTheWeb()
    ? { id: "chatgpt", label: "ChatGPT", key: false, step: "In ChatGPT’s settings, turn on developer mode for apps, then add a custom app with this address:", text: (a) => `${a}/mcp`,
      note: "ChatGPT asks you to sign in here. You choose there what it may do. Its menus change often." }
    : { id: "chatgpt", label: "ChatGPT", key: true, name: "Codex", step: "ChatGPT on the web cannot reach this computer. Codex, which signs in with the same account, can. Run these two lines in a terminal:",
      text: (a, t) => `export ALEPHGRID_AGENT_TOKEN=${t}\ncodex mcp add alephgrid --url ${a}/mcp --bearer-token-env-var ALEPHGRID_AGENT_TOKEN` },
  { id: "gemini", label: "Gemini", key: true, step: "Run this once in a terminal:",
    text: (a, t) => `gemini mcp add --transport http --header "Authorization: Bearer ${t}" alephgrid ${a}/mcp` },
  { id: "other", label: "Other", key: true, name: "Agent", step: "Give your agent this address and header:",
    text: (a, t) => `${a}/mcp\nAuthorization: Bearer ${t}` },
];

const live = (c: AgentConnection) => !c.revoked_at && c.expires_at > Date.now();

export function copyButton(text: () => string, box: HTMLElement, name = "Copy"): HTMLElement {
  const label = el("span", {}, name);
  return el("button", { class: "btn btn-small", type: "button", onclick: async () => {
    try {
      await navigator.clipboard.writeText(text());
      label.textContent = "Copied";
      setTimeout(() => { label.textContent = name; }, 2000);
    } catch {
      // The page may not write to the clipboard: select the text for the person to copy.
      getSelection()?.selectAllChildren(box);
    }
  } }, icon("copy", 14), label);
}

let shut: ((refocus: boolean) => void) | null = null;

interface Setup {
  /** The agents to choose from, and what to paste into the chosen one. */
  tabs: HTMLElement;
  setup: HTMLElement;
}

const READ = ["read"], EDIT = ["read", "propose"];

interface SetupOptions {
  /** Why no key can be made here, if so. */
  disabled?: string | false;
  near: () => Element;
  /** A key was made: its connection. */
  made: (c: AgentConnection) => void;
  /** What a new key allows. */
  scopes?: () => string[];
}

/** The choice of an agent app and what to paste into it. The command shows before there is a
 *  key, with a word in its place; a key is made on request and shown once. */
export function agentSetup(space: string, o: SetupOptions): Setup {
  const address = location.origin + BASE, all = clients();
  /** The keys made here, by app: each app gets its own, so that each can be stopped alone. */
  const keys = new Map<string, string>();
  let client = all[0];
  const tabs = el("div", { class: "seg agent-apps", role: "group", "aria-label": "Your agent" });
  const setup = el("div", { class: "connect-setup" });
  const draw = () => {
    const token = keys.get(client.id);
    tabs.replaceChildren(...all.map((c) => el("button", { type: "button", "aria-pressed": c === client ? "true" : "false", onclick: () => {
      client = c;
      draw();
      tabs.querySelector<HTMLElement>('[aria-pressed="true"]')?.focus();
    } }, c.label)));
    const text = client.text(address, token ?? "YOUR_KEY");
    const code = el("code", { class: "connect-code", tabindex: "0", role: "group", "aria-label": client.step }, text);
    const copy = copyButton(() => text, code);
    const make = el("button", { class: "btn btn-primary btn-small", type: "button", disabled: !!o.disabled, title: o.disabled || false, onclick: async () => {
      make.disabled = true;
      const { id, label, name } = client;
      try {
        const out = await api.createAgent(name ?? label, space, null, DAYS, { scopes: o.scopes?.() ?? EDIT });
        keys.set(id, out.secret);
        draw();
        setup.querySelector<HTMLElement>("button")?.focus();
        o.made(out.connection);
      } catch (e) { make.disabled = false; toastError(e, o.near()); }
    } }, "Create key");
    const note = client.note ?? (token ? `The key is shown only now. It works for ${DAYS} days.` : "The key takes the place of YOUR_KEY.");
    setup.replaceChildren(el("p", {}, client.step), code,
      el("div", { class: "connect-row" }, el("p", { class: "connect-note" }, note), client.key && !token ? make : copy));
  };
  draw();
  return { tabs, setup };
}

/** The connections that still work, of the agents that read `space`. */
export const liveAgents = async (space: string): Promise<AgentConnection[]> =>
  (await api.agents().catch(() => [])).filter((c) => live(c) && c.space_id === space);

export interface ConnectOptions {
  /** A key was made, changed or removed. */
  changed?: () => void;
  /** What agents may do here now. */
  writing?: AgentWriting;
  /** Something to ask the agent. */
  example?: string;
}

/** Opens the popover under `button`, or closes it. The agent reads the workbooks kept together
 *  with this one (`space`). */
export function connectPopover(button: HTMLButtonElement, space: string, o: ConnectOptions = {}): void {
  if (shut) { shut(true); return; }
  closeMenu();
  const list = el("ul", { class: "connect-list", "aria-label": "Your keys" });
  const state = el("p", { class: "connect-state", role: "status" });
  let edits = true;
  /** The key made in this popover, watched until its agent calls. */
  let made: AgentConnection | null = null, connected = false;

  const drawList = async () => {
    const all = await liveAgents(space);
    const now = made && all.find((c) => c.id === made!.id);
    if (now?.last_used && !connected) { connected = true; o.changed?.(); }
    // Connected: the command and the key have done their work, and give way to what to do next.
    steps.hidden = connected;
    done.hidden = !connected;
    if (connected) doneName.textContent = `${made!.name} is connected`;
    const said = made && !connected ? "Not connected yet" : "";
    state.hidden = !said;
    if (state.textContent !== said) state.replaceChildren(el("span", { class: "agent-dot", "data-state": connected ? "on" : "off", "aria-hidden": "true" }), said);
    list.hidden = !all.length;
    const key = JSON.stringify(all.map((c) => [c.id, c.name, !!c.last_used, c.scopes]));
    if (list.dataset.shown === key) return;
    list.dataset.shown = key;
    list.replaceChildren(...all.map((c) => el("li", {},
      el("span", { class: "agent-dot", "data-state": c.last_used ? "on" : "off", "aria-hidden": "true" }),
      el("span", { class: "connect-name", title: c.name }, c.name, el("span", { class: "connect-note" }, `${c.last_used ? "Connected" : "Never used"}${c.scopes.includes("propose") ? "" : ", read only"}`)),
      c.scopes.includes("propose") ? el("button", { class: "btn btn-ghost btn-small", type: "button", "aria-label": `Make ${c.name} read only`, onclick: async () => {
        try {
          await api.updateAgent(c.id, { scopes: READ });
          toast(`“${c.name}” now only reads`);
          o.changed?.();
        } catch (e) { toastError(e, box); }
        await drawList();
        box.focus();
      } }, "Read only") : null,
      el("button", { class: "btn btn-ghost btn-small", type: "button", "aria-label": `Remove the key of ${c.name}`, onclick: async () => {
        try {
          await api.revokeAgent(c.id);
          toast(`“${c.name}” no longer has access`);
          o.changed?.();
        } catch (e) { toastError(e, box); }
        await drawList();
        box.focus();
      } }, "Remove"))));
    if (box.isConnected) place();
  };

  const { tabs, setup } = agentSetup(space, { near: () => box, scopes: () => (edits ? EDIT : READ), made: (c) => { made = c; connected = false; o.changed?.(); void drawList(); } });
  const may = el("p", { class: "connect-may" });
  const access = el("div", { class: "seg-pair", role: "group", "aria-label": "What it may do" });
  const drawAccess = () => {
    may.textContent = edits ? mayDo(o.writing ?? USUAL_WRITING) : "It can read, and change nothing.";
    access.replaceChildren(...([[false, "Read only"], [true, "Read and edit"]] as const).map(([on, label]) => el("button", { type: "button", "aria-pressed": on === edits ? "true" : "false", onclick: async () => {
      const before = edits;
      edits = on;
      drawAccess();
      access.querySelector<HTMLElement>('[aria-pressed="true"]')?.focus();
      if (!made || before === on) return;
      // The key made here follows the choice.
      try { made = await api.updateAgent(made.id, { scopes: on ? EDIT : READ }); o.changed?.(); void drawList(); }
      catch (e) { edits = before; drawAccess(); toastError(e, box); }
    } }, icon("check", 12), label)));
  };
  drawAccess();
  const ask = o.example ?? "What is in this workbook?", asked = el("b", {}, ask);
  const doneName = el("span");
  const done = el("div", { class: "connect-done", role: "status", hidden: true },
    el("h3", {}, el("span", { class: "agent-dot", "data-state": "on", "aria-hidden": "true" }), doneName),
    el("p", {}, "Now ask it, in its own app:"),
    el("div", { class: "connect-row" }, asked, copyButton(() => ask, asked)));
  const steps = el("div", { class: "connect-steps" }, tabs, setup,
    o.example ? el("p", { class: "connect-ask" }, "Then ask it something, for example: ", el("b", {}, o.example)) : null);
  const box: HTMLElement = el("div", { class: "connect-popover", role: "dialog", "aria-label": "Connect your agent", tabindex: "-1" },
    el("h2", {}, "Connect your agent"),
    el("p", {}, "You talk to it in its own app. It reads all your workbooks here, and its changes show up here."),
    done, access, may, steps, state, el("p", { class: "dialog-error", role: "alert" }), list);

  const abort = new AbortController(), { signal } = abort;
  const close = shut = (refocus) => {
    if (signal.aborted) return;
    abort.abort();
    clearInterval(watch);
    box.remove();
    shut = null;
    button.setAttribute("aria-expanded", "false");
    if (refocus) button.focus();
  };
  const place = () => {
    if (!button.isConnected) { close(false); return; }
    // A narrow window has no room for the button in the title row: under the row then.
    const shown = button.getClientRects().length ? button : button.closest(".appbar") ?? button;
    const at = shown.getBoundingClientRect();
    // In the title row it lines up with the window's edge; elsewhere with its button, above it
    // when there is no room below.
    const inBar = !!button.closest(".appbar"), below = innerHeight - at.bottom - 14 >= box.offsetHeight;
    box.style.left = `${Math.max(8, inBar ? innerWidth - box.offsetWidth - 8 : Math.min(at.left, innerWidth - box.offsetWidth - 8))}px`;
    box.style.top = `${inBar || below ? at.bottom + 6 : Math.max(8, at.top - 6 - box.offsetHeight)}px`;
  };
  document.addEventListener("pointerdown", (e) => { if (!box.contains(e.target as Node) && !button.contains(e.target as Node)) close(false); }, { capture: true, signal });
  document.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(true); } }, { capture: true, signal });
  addEventListener("resize", place, { signal });
  addEventListener("popstate", () => close(false), { signal });

  // The first call of a new key is seen within a few seconds.
  const watch = window.setInterval(() => { if (made && !connected && !document.hidden) void drawList(); }, 3000);

  document.body.append(box);
  place();
  button.setAttribute("aria-expanded", "true");
  box.focus();
  void drawList();
}
