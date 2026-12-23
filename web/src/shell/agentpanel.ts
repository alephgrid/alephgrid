// The agent beside the grid: its button in the title row, and the panel with what it may do,
// what it is doing, the changes that wait for a person and the ones it made. The panel asks the
// server for the feed again after every event that can change it; it never polls.

import { withStepUp } from "../agents";
import { agentName, decided, deletedColumns, decision, didWords, doingWords, leavesMarks, mayDo, mayDoShort, plainWords, spansOf, stepName, stepWords, USUAL_WRITING, whyWaiting, type Span } from "../agentwords";
import { api, type Rpc } from "../api";
import { changesetApi } from "../changesets";
import { formatCount } from "../format";
import { icon } from "../icons";
import type { AgentFeed, AgentStep, AgentWaiting, AgentWriting, EffectPlace } from "../protocol";
import { VIEW_ONLY } from "../roles";
import { store, stored, unstore } from "../storage";
import type { AgentConnection, ServerEvent } from "../types";
import { confirmDialog, busy, disabledFor, dismissAdvice, el, showMenu, toast, toastError, type MenuItem } from "../ui";
import { assistantSettings } from "./assistantsettings";
import { Chat, type ChatHost } from "./chat";
import { copyButton, liveAgents, type ConnectOptions } from "./connect";
import { panelEdge, type RightPanel } from "./rightpanel";

/** Changes come in runs: ask once they pause. */
const SETTLE_MS = 120;
/** An agent works while a call runs and for this long after one: it thinks between calls. */
const IDLE_MS = 15_000;
/** A call whose end was never told. */
const LOST_MS = 300_000;
const STEPS = 100;
const MAX_EDITED = 200;

/** Cells of a sheet that an agent changed. */
export interface AgentMark { sheet: string; span: Span; title: string; column: boolean; except: Span[] }

/** What "Show in sheet" outlines. */
export interface Shown {
  places: EffectPlace[];
  /** Columns a change deletes, whose places have no address. */
  columns: { table: string; column: string }[];
  /** It deletes: red instead of the agent's blue. */
  danger: boolean;
  /** Said on the outline: "Claude Code · will delete". */
  name: string;
  /** The records it deletes, by id, as far as they are known (`all`: every one). Rows of a sorted
   *  or filtered Table are found by these, never by the row numbers of the time it was asked. */
  gone?: { table: string; ids: number[]; all: boolean; /** Every record it deletes, as runs of ids. */ runs?: [number, number][] };
}

/** What the panel says about a table: its columns in the order the grid shows, and its rows. */
export interface TableFacts { columns: { name: string; number: boolean }[]; rows: number; /** Sorted or filtered: its row numbers are not those of its own order. */ arranged: boolean }

interface Host {
  id: string;
  space: () => string;
  owner: () => boolean;
  viewer: () => boolean;
  rpc: Rpc;
  right: RightPanel;
  connect: (o: ConnectOptions) => void;
  /** Something to ask about this workbook. */
  example: () => string;
  /** Select the cells a step changed. */
  go: (s: Shown) => Promise<void>;
  /** Outline what a waiting change touches, and with `move` go there; null takes the outline away. */
  outline: (s: Shown | null, move: boolean) => Promise<void>;
  table: (name: string) => TableFacts | undefined;
  /** Take back a step, or do it again: what the server refused, or null. */
  flip: (step: number, redo: boolean) => Promise<string | null>;
  /** The marks in the grid are others now. */
  marked: () => void;
  /** What the chat with the built-in assistant asks of the workbook. */
  chat: Pick<ChatHost, "examples" | "look" | "go" | "sheet">;
}

interface Edited { sheet: string; span: Span; step: number }
interface Activity { agent: string; words: string; at: number; /** What a call that still runs does. */ doing: string;
  /** Its words for the change or the task, and how many calls that took so far. */ task?: string; calls: number }
interface GoingRow { place: number | null; values: Record<string, unknown> }

const clock = (ms: number): string => {
  const d = new Date(ms);
  return d.toDateString() === new Date().toDateString()
    ? `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`
    : d.toLocaleDateString("en-GB", { day: "numeric", month: "short" });
};
const message = (e: unknown): string => { const m = (e as Error).message; return `${m.charAt(0).toUpperCase()}${m.slice(1)}${/[.!?]$/.test(m) ? "" : "."}`; };
/** Text with the addresses in it set as code. */
const rich = (text: string): (string | HTMLElement)[] => text.split(/((?:[^\s!“”]+!)?[A-Z]{1,3}\d+(?::[A-Z]{1,3}\d+)?(?![\w]))/).filter(Boolean)
  .map((part) => (/^(?:[^\s!“”]+!)?[A-Z]{1,3}\d+(?::[A-Z]{1,3}\d+)?$/.test(part) ? el("code", { class: "agent-at" }, part) : part));
const small = (label: string, run: (b: HTMLButtonElement) => void, o: { kind?: string; icon?: Parameters<typeof icon>[0]; key: string; name?: string }): HTMLButtonElement => {
  const b: HTMLButtonElement = el("button", { class: `btn btn-small${o.kind ? ` ${o.kind}` : ""}`, type: "button", "data-key": o.key, "aria-label": o.name ?? false, onclick: () => run(b) }, o.icon ? icon(o.icon, 14) : null, label);
  return b;
};

/** A table in a card shows the columns that fit whole, and says how many more there are. The row
 *  number and the first column always stay. */
function wholeColumns(box: HTMLElement): HTMLElement {
  const table = box.querySelector("table")!, rows = [...table.rows], count = rows[0]?.cells.length ?? 0, more = el("span", { class: "agent-more" });
  if (count < 3 || table.classList.contains("two")) return box;
  table.caption!.append(more);
  const show = (n: number) => { for (const r of rows) [...r.cells].forEach((c, i) => { c.hidden = i >= n; }); };
  let width = 0;
  new ResizeObserver(() => {
    if (!box.clientWidth || box.clientWidth === width) return;
    width = box.clientWidth;
    let n = count;
    for (show(n); n > 2 && table.offsetWidth > width; show(n)) n--;
    more.textContent = n < count ? `+${count - n} column${count - n === 1 ? "" : "s"}` : "";
    more.title = [...rows[0].cells].slice(n).map((c) => c.textContent).join(", ");
  }).observe(box);
  return box;
}

export class AgentPanel {
  readonly button: HTMLButtonElement;
  /** Opens the chat with the built-in assistant; hidden where there is none. */
  readonly ask: HTMLButtonElement;
  /** Says what an agent did to people who do not see the panel. */
  readonly live = el("div", { class: "sr-only", role: "status", "aria-live": "polite" });
  marks: AgentMark[] = [];

  private feed: AgentFeed | null = null;
  private agents: AgentConnection[] = [];
  private activity = new Map<string, Activity>();
  private timer = 0;
  private idleTimer = 0;
  private asked = 0;
  private disposed = false;
  private panel: HTMLElement | null = null;
  private chat: Chat;
  private tab: "chat" | "changes" = "changes";
  private tabs = el("div", { class: "agent-tabs", role: "group", "aria-label": "Panel" });
  private body = el("div", { class: "agent-body" });
  private sections = new Map<string, { node: HTMLElement; shown: string }>();
  private head = el("header", { class: "right-panel-head" });
  private foot = el("footer", { class: "agent-foot" });
  /** The setting is being changed: what is chosen so far. */
  private draft: AgentWriting | null = null;
  /** The change the person asked to see, and the one whose outline is in the grid: while the
   *  panel is open the first waiting change is outlined without being asked. */
  private outlined = "";
  private drawn = "";
  private hidden = new Set<string>();
  /** Cards opened and closed by hand; else only the first one is open. */
  private opened = new Map<string, boolean>();
  /** Refusals, by step or changeset, and changes that could not be applied and are gone. */
  private problems = new Map<string, string>();
  private gone: { id: string; title: string; why: string; ask: string }[] = [];
  /** The rows a waiting change deletes. */
  private rows = new Map<string, { table: string; rows: GoingRow[]; ids: number[]; all: boolean }>();
  /** What came of the assistant's changes that waited: kept in the browser, for its chat. */
  private outcomes: Record<string, { words: string; title?: string }>;
  private asking = new Set<string>();
  /** Waiting for the first feed, which says whether the panel opens by itself. */
  private arriving = false;
  private known: { steps: number; waiting: Set<string> } | null = null;
  private edited: Edited[];
  private readonly key: (name: string) => string;
  private readonly focused = () => this.refresh();

  constructor(private host: Host) {
    this.key = (name) => `alephgrid-agent-${name}-${host.id}`;
    try { this.edited = JSON.parse(stored(this.key("edited")) ?? "[]"); } catch { this.edited = []; }
    try { this.outcomes = JSON.parse(stored(this.key("decided")) ?? "{}"); } catch { this.outcomes = {}; }
    this.button = el("button", { class: "agent-pill", type: "button", onclick: () => this.press() });
    this.ask = el("button", { class: "ask-pill", type: "button", hidden: true, title: "Ask the assistant about this workbook", onclick: () => this.toggle("chat") }, icon("comment"), el("span", {}, "Ask"));
    this.chat = new Chat({ rpc: host.rpc, owner: host.owner, ...host.chat, settings: () => this.settings(), say: (t) => { this.live.textContent = t; },
      waiting: () => this.sections.get("waiting")?.node.scrollIntoView({ block: "nearest" }),
      changes: () => { this.show("changes"); this.focusOn("tab-changes"); },
      record: (step) => {
        const s = this.feed?.steps.find((x) => x.step === step);
        return s && { row: () => this.step(s, false, "div"), stands: !s.undone, shown: JSON.stringify([s, this.problems.get(`step-${step}`)]) };
      },
      outcome: (id) => this.outcome(id),
      keep: (name, value) => { if (value !== undefined) store(this.key(name), value); return stored(this.key(name)); },
      changed: () => { this.ask.hidden = !this.chat.offered; this.drawButton(); this.draw(); this.reopen(); } });
    this.drawButton();
    window.addEventListener("focus", this.focused);
  }

  /** The workbook is open: read the feed, and open the panel if it was open here before. */
  async start(): Promise<void> {
    this.arriving = true;
    await Promise.all([this.chat.read(), this.read()]);
  }

  /** Open again what was open before the reload, once: when the feed is here and somebody to show
   *  is known (an agent, or the assistant, whose state can come after the feed). */
  private reopened = false;
  private reopen(): void {
    if (this.reopened || this.arriving || this.disposed || !(this.connected || this.chat.offered)) return;
    this.reopened = true;
    if (this.panel) return;
    if (stored(this.key("panel")) === "open" && innerWidth > 900 && !this.host.right.openId) this.open(false);
  }

  /** The first feed is here (a later read can overtake the one that `start` made). */
  private arrive(): void {
    if (!this.arriving) return;
    this.arriving = false;
    // A link to a waiting change (`?changeset=`) opens the panel, where it is decided.
    const asked = new URLSearchParams(location.search).get("changeset");
    if (asked && this.feed?.waiting.some((w) => w.changeset === asked)) this.open();
    else this.reopen();
  }

  dispose(): void {
    this.disposed = true;
    clearTimeout(this.timer);
    clearTimeout(this.idleTimer);
    window.removeEventListener("focus", this.focused);
    this.chat.dispose();
  }

  onEvent(e: ServerEvent): void {
    if (e.event === "assistant") { this.chat.onUpdate(e.update); return; }
    if (e.event === "resync" || e.event === "agents_changed" || e.event === "role_changed") void this.chat.read();
    if (e.event === "agent_activity") {
      const running = e.done === false, last = this.activity.get(e.connection), before = last && Date.now() - last.at < IDLE_MS ? last : undefined;
      const fresh = !before || (!!e.task && e.task !== before.task);
      this.activity.set(e.connection, { agent: agentName(e.agent), words: running ? before?.words ?? "" : didWords(e.tool, e.ok), at: Date.now(), doing: running ? doingWords(e.tool, e.sheet, e.range) : "",
        // The task stays while its calls follow each other, and they are counted.
        task: e.task ?? before?.task, calls: running ? (fresh ? 1 : before!.calls + 1) : before?.calls ?? 1 });
      // Its first call makes the assistant's connection: until that is known, this could be it.
      if (this.chat.offered && !this.chat.state?.connection) void this.chat.learn();
      this.drawButton();
      this.draw();
      this.refresh();
    } else if ("revision" in e || e.event === "changeset_changed" || e.event === "role_changed" || e.event === "resync") this.refresh();
  }

  refresh(): void {
    clearTimeout(this.timer);
    this.timer = window.setTimeout(() => void this.read(), SETTLE_MS);
  }

  /** A person changed these cells: they are not the agent's any more. */
  personEdited(sheet: string, span: Span): void {
    if (!this.marks.some((m) => m.sheet === sheet && m.span.r0 <= span.r1 && span.r0 <= m.span.r1 && m.span.c0 <= span.c1 && span.c0 <= m.span.c1)) return;
    this.edited = [...this.edited, { sheet, span, step: this.feed?.steps[0]?.step ?? 0 }].slice(-MAX_EDITED);
    store(this.key("edited"), JSON.stringify(this.edited));
    this.mark();
  }

  // ---------------------------------------------------------------- state

  /** The built-in assistant's connection. While its first turn runs it has none that is known,
   *  and its name tells it. */
  private mine(id?: string, agent?: string): boolean {
    if (!this.chat.offered || !id) return false;
    const known = this.chat.state?.connection;
    return known ? id === known : /^Assistant( \(|$)/.test(agent ?? this.activity.get(id)?.agent ?? "");
  }

  /** An agent from outside works, or worked, on this workbook. */
  get connected(): boolean {
    return !!this.agents.length || !!this.feed?.waiting.some((w) => !this.mine(w.connection, w.agent)) || [...this.activity].some(([id, a]) => !this.mine(id, a.agent));
  }

  /** The agent the button names: the one that waits, else the one that called last. */
  private get lead(): { id?: string; name: string; last?: number; stopped: boolean; connection?: AgentConnection } {
    // The assistant has its own button: it leads only while no other agent is here.
    const others = this.connected, ok = (id?: string, agent?: string) => !others || !this.mine(id, agent);
    const f = this.feed, w = f?.waiting.find((x) => ok(x.connection, x.agent)), step = f?.steps.find((x) => ok(x.connection, x.agent));
    const recent = [...this.activity].filter(([id, a]) => ok(id, a.agent)).sort((a, b) => b[1].at - a[1].at)[0];
    const c = [...this.agents].sort((a, b) => (b.last_used ?? 0) - (a.last_used ?? 0))[0];
    const id = w?.connection ?? recent?.[0] ?? c?.id ?? step?.connection;
    const connection = this.agents.find((a) => a.id === id);
    const name = agentName(connection?.name ?? w?.agent ?? recent?.[1].agent ?? step?.agent ?? "Agent");
    const last = Math.max(id ? this.activity.get(id)?.at ?? 0 : 0, connection?.last_used ?? 0, f?.steps.find((s) => s.connection === id)?.at_ms ?? 0);
    return { id, name, last: last || undefined, stopped: !!f?.stopped.some((s) => s.connection === id), connection };
  }

  private async read(): Promise<void> {
    const turn = ++this.asked;
    const [feed, agents] = await Promise.all([this.host.rpc.call("agent_feed", { limit: STEPS }).catch(() => null), liveAgents(this.host.space())]);
    if (this.disposed || turn !== this.asked) return;
    if (feed) this.feed = feed;
    this.agents = agents.filter((c) => c.last_used && (!c.workbooks || c.workbooks.includes(this.host.id)));
    this.announce();
    for (const w of this.feed?.waiting ?? []) void this.readRows(w);
    if (this.outlined && !this.feed?.waiting.some((w) => w.changeset === this.outlined)) this.clearOutline();
    this.mark();
    this.chat.recorded();
    this.drawButton();
    this.draw();
    this.arrive();
  }

  /** The first rows a change deletes, to show in its card. */
  private async readRows(w: AgentWaiting): Promise<void> {
    if (this.rows.has(w.changeset) || !w.tables.some((t) => t.deleted)) return;
    this.rows.set(w.changeset, { table: "", rows: [], ids: [], all: false });
    try {
      const cs = await changesetApi.get(this.host.id, w.changeset);
      const t = cs.samples.find((x) => x.sample_deleted.length);
      if (!t) return;
      const ids = t.sample_deleted.map((x) => Number(x._rf_id));
      const places = ids.every(Number.isFinite) ? await this.host.rpc.call("record_places", { table: t.table, records: ids }).catch(() => []) : [];
      this.rows.set(w.changeset, { table: t.table, ids, all: ids.length === w.tables.reduce((n, x) => n + x.deleted, 0), rows: t.sample_deleted.map((values, i) => ({ values, place: places[i] ?? null }))
        .sort((a, b) => (a.place ?? 0) - (b.place ?? 0)).slice(0, 5) });
      this.draw();
      this.drawn = "again";
      this.syncOutline();
    } catch { /* the card says what it does without them */ }
  }

  /** Say what is new since the last look. The first look says nothing. */
  private announce(): void {
    const f = this.feed;
    if (!f) return;
    const before = this.known, waiting = new Set(f.waiting.map((w) => w.changeset));
    this.chat.settle(waiting);
    this.known = { steps: Math.max(before?.steps ?? 0, f.steps[0]?.step ?? 0), waiting };
    if (!before) return;
    const asks = f.waiting.filter((w) => !before.waiting.has(w.changeset));
    const made = f.steps.filter((s) => s.step > before.steps && !s.approved);
    if (asks.length && !this.panel) {
      toast(`${agentName(asks[0].agent)} needs your decision. ${decision(asks[0]).title}`, "info", 8000, { label: "Open", run: () => { if (this.mine(asks[0].connection, asks[0].agent)) this.tab = "chat"; this.open(); } });
    } else if (asks.length) this.live.textContent = `Change waiting for you. ${agentName(asks[0].agent)}: ${decision(asks[0]).title}`;
    if (made.length && !(asks.length && this.panel)) this.live.textContent = `Change applied. ${made[0].agent}: ${made[0].label}${made.length > 1 ? `, and ${made.length - 1} more` : ""}`;
  }

  /** Work out the marks from the steps that stand. */
  private mark(): void {
    const cleared = Number(stored(this.key("cleared"))) || 0;
    this.marks = (this.feed?.steps ?? []).filter((s) => !s.undone && s.step > cleared && leavesMarks(s.effect) && (s.effect.cells || s.effect.formatted || s.effect.added.length)).flatMap((s) =>
      s.effect!.places.flatMap((p) => (p.range ? spansOf(p.range) : []).filter((span) => s.effect!.cells || s.effect!.formatted || span.r1 === Infinity).map((span): AgentMark => ({
        sheet: p.sheet, span, column: span.r1 === Infinity, title: `Changed by ${agentName(s.agent)}, ${clock(s.at_ms)}: ${stepName(s)}`,
        except: this.edited.filter((e) => e.sheet === p.sheet && e.step >= s.step).map((e) => e.span),
      }))));
    this.host.marked();
  }

  clearMarks(): void {
    store(this.key("cleared"), String(this.feed?.steps[0]?.step ?? 0));
    this.edited = [];
    unstore(this.key("edited"));
    this.mark();
    this.draw();
  }

  private clearOutline(): void {
    this.outlined = "";
    this.syncOutline();
  }

  /** The grid outlines the change that was asked for, else the first one that waits. */
  /** A Table was sorted, filtered or put back: the numbers in the cards and the outline follow. */
  arranged(): void {
    this.drawn = "again";
    this.draw();
    this.syncOutline();
  }

  private syncOutline(move = false): void {
    const waiting = this.panel ? this.feed?.waiting ?? [] : [];
    const w = waiting.find((x) => x.changeset === this.outlined) ?? waiting.find((_, i) => i === 0 && !this.hidden.has(waiting[0].changeset));
    if (!move && this.drawn === (w?.changeset ?? "")) return;
    this.drawn = w?.changeset ?? "";
    if (!w) { void this.host.outline(null, false); return; }
    const d = decision(w), e = w.sheet_effect, going = this.rows.get(w.changeset);
    void this.host.outline({ ...(e?.rows_deleted && going?.table ? { gone: { table: going.table, ids: going.ids, all: going.all, runs: w.tables.find((t) => t.table === going.table)?.deleted_records } } : {}), places: e?.places ?? [], columns: e && !e.places.some((p) => p.range) ? deletedColumns(e) : [], danger: d.deletes, name: `${agentName(w.agent)} · ${d.tag}` }, move);
  }

  /** What to call an agent's step, and whose it was, as the panel says it. */
  words(step: number): { label: string; agent: string } | undefined {
    const s = this.feed?.steps.find((x) => x.step === step);
    return s && { label: stepName(s), agent: agentName(s.agent) };
  }

  // ---------------------------------------------------------------- the assistant

  /** After the connection was lost: what was missed is read again. */
  reconnected(): void { void this.chat.read(); this.refresh(); }

  /** Why the assistant cannot be asked here, or null. */
  get noChat(): string | null { return this.chat.offered ? null : "The assistant is turned off on this server"; }

  settings(): void {
    void assistantSettings((what) => { if (what === "key") this.chat.keyChanged(); void this.chat.read(); }, { replace: this.chat.refused });
  }

  /** What a person decided on one of the assistant's changes. Decided here, it is remembered;
   *  decided elsewhere, the server is asked once. */
  private outcome(id: string): { words: string; undo?: HTMLElement } | undefined {
    const known = this.outcomes[id];
    if (!known) {
      if (!this.asking.has(id)) {
        this.asking.add(id);
        void changesetApi.get(this.host.id, id).then((cs) => {
          if (cs.state === "pending") { this.asking.delete(id); return; }
          const d = decision({ changeset: id, title: cs.title, reason: "", agent: "", at_ms: 0, taint: [], tables: cs.samples.map((t) => ({ table: t.table, inserted: t.inserted, updated: t.updated, deleted: t.deleted })) });
          const words = cs.state === "applied" ? d.done : cs.state === "rejected" ? d.kept : cs.state === "withdrawn" ? "The assistant took it back" : "Not applied";
          if (!this.outcomes[id]) this.remember(id, { words, ...(cs.state === "applied" ? { title: cs.title } : {}) });
          this.chat.recorded();
        }).catch(() => { /* the step says that it was decided */ });
      }
      return undefined;
    }
    const step = known.title === undefined ? undefined : this.feed?.steps.find((s) => s.approved && stepName(s) === known.title);
    if (step?.undone) return { words: `${known.words}. This was undone.` };
    return { words: known.words, undo: step?.can_undo && !this.host.viewer() ? this.undoButton(step) : undefined };
  }
  private remember(id: string, what: { words: string; title?: string }): void {
    this.outcomes = Object.fromEntries([...Object.entries(this.outcomes).filter(([k]) => k !== id), [id, what]].slice(-50));
    store(this.key("decided"), JSON.stringify(this.outcomes));
  }

  private drawTabs(): void {
    const on = this.chat.offered, waiting = this.feed?.waiting.length ?? 0;
    if (!on) this.tab = "changes";
    this.tabs.hidden = !on;
    const shown = JSON.stringify([this.tab, waiting]);
    if (this.tabs.dataset.shown === shown) return;
    this.tabs.dataset.shown = shown;
    const had = this.tabs.contains(document.activeElement);
    const tab = (id: "chat" | "changes", label: string, count = 0) => el("button", { type: "button", "aria-pressed": String(this.tab === id), "data-key": `tab-${id}`, onclick: () => this.show(id) },
      label, count ? el("span", { class: "agent-pill-count", "aria-label": `${formatCount(count)} waiting for you` }, formatCount(count)) : null);
    this.tabs.replaceChildren(el("div", { class: "seg-pair" }, tab("chat", "Chat"), tab("changes", "Changes", waiting)));
    if (had) this.focusOn(`tab-${this.tab}`);
  }

  private show(tab: "chat" | "changes"): void {
    this.tab = tab;
    store(this.key("tab"), tab);
    this.drawButton();
    this.draw();
    if (tab === "chat") this.chat.toEnd(); else this.body.scrollTop = 0;
  }

  /** The chat in place of the changes: the same cards for what waits stand under the conversation. */
  private place(): void {
    const chat = this.tab === "chat", waiting = this.sections.get("waiting")?.node;
    this.body.classList.toggle("chatting", chat);
    if (chat && this.chat.body.parentElement !== this.body) this.body.prepend(this.chat.body);
    if (!chat) this.chat.body.remove();
    for (const [id, s] of this.sections) if (id !== "waiting") s.node.hidden = chat;
    if (waiting && chat && waiting.parentElement !== this.chat.slot) this.chat.slot.append(waiting);
    if (waiting && !chat && waiting.parentElement !== this.body) this.body.prepend(waiting);
    if (this.panel) { this.foot.hidden = chat || !this.connected; this.chat.foot.toggleAttribute("data-off", !chat); }
  }

  private chatHead(): void {
    const s = this.chat.state, on = this.chat.ready && !this.chat.refused, sub = !s || s.off ? "Off in this workbook" : !s.key ? "Not set up" : this.chat.refused ? "Key not accepted" : `Key ending in ${s.key.last4}`;
    const shown = JSON.stringify(["chat", sub, s?.items.length, s?.off, !!s?.key, this.host.owner()]);
    if (this.head.dataset.shown === shown) return;
    this.head.dataset.shown = shown;
    const had = this.head.contains(document.activeElement) ? (document.activeElement as HTMLElement).dataset.key ?? "" : "";
    const more: HTMLButtonElement = el("button", { class: "icon-btn", type: "button", "data-key": "more", "aria-label": "Assistant options", title: "More", "aria-haspopup": "menu", onclick: () => {
      const r = more.getBoundingClientRect();
      showMenu([
        { label: "New chat", icon: "plus", disabled: !s?.items.length && "This chat is empty", action: () => void this.chat.clear() },
        { label: "Key and model…", action: () => this.settings() },
        { label: "Connect another agent…", icon: "plug", disabled: !this.host.owner() && "Only an owner can connect agents", action: () => this.connect() },
        ...(this.host.owner() && !s?.off ? ["sep" as const, { label: "Turn off in this workbook", action: () => void this.chat.turn(false) }] : []),
      ], r.right - 220, r.bottom + 4, { label: "Assistant options", minWidth: 220 });
    } }, icon("more"));
    this.head.replaceChildren(el("span", { class: "agent-mark", "aria-hidden": "true" }, "A"),
      el("div", { class: "agent-id" }, el("h2", {}, el("span", {}, "Assistant"), el("span", { class: "agent-dot", "data-state": on ? "on" : "off", "aria-hidden": "true" })), el("p", {}, sub)),
      more,
      el("button", { class: "icon-btn", type: "button", "data-key": "close", "aria-label": "Close the agent panel", title: "Close (Esc)", onclick: () => this.host.right.close("agent") }, icon("x")));
    if (had) this.focusOn(had);
  }

  // ---------------------------------------------------------------- the button

  private press(): void {
    if (this.connected) this.toggle(); else this.connect();
  }

  /** Open the way to connect an agent. */
  connect(): void {
    this.host.connect({ changed: () => this.refresh(), writing: this.feed?.writing, example: this.host.example() });
  }

  /** What the button does, for menus that stand in for it. */
  get action(): string { return this.connected ? `Agent: ${this.lead.name}` : "Connect agent…"; }

  private drawButton(): void {
    const { button } = this, on = this.connected, { name, stopped } = this.lead, waits = this.feed?.waiting ?? [], chatting = !!this.panel && this.tab === "chat";
    // The built-in assistant has its own button: its dot while it works, and what it asks.
    const mine = this.chat.offered ? waits.filter((w) => this.mine(w.connection, w.agent)).length : 0, asks = waits.length - mine;
    this.ask.setAttribute("aria-expanded", String(chatting));
    this.ask.toggleAttribute("data-asks", mine > 0);
    this.ask.replaceChildren(icon("comment"), el("span", {}, "Ask"), ...(this.chat.state?.running ? [el("span", { class: "agent-dot", "data-state": "on", role: "img", "aria-label": "working" })] : []), ...(mine ? [el("span", { class: "agent-pill-ask" }, el("span", { class: "agent-pill-count" }, formatCount(mine)), el("span", { class: "agent-pill-words" }, mine === 1 ? "needs you" : "need you"))] : []));
    const shown = JSON.stringify([on, name, stopped, asks, !!this.panel, chatting, this.host.owner()]);
    if (button.dataset.shown === shown) return;
    button.dataset.shown = shown;
    // Only an owner connects agents; whoever sees an agent's work can open the panel.
    button.hidden = !on && !this.host.owner();
    button.dataset.state = !on ? "none" : stopped ? "off" : "on";
    button.toggleAttribute("data-asks", asks > 0);
    if (on) button.removeAttribute("aria-haspopup"); else button.setAttribute("aria-haspopup", "dialog");
    button.setAttribute("aria-expanded", String(on && !!this.panel && !chatting));
    const state = stopped ? "stopped" : asks ? `${formatCount(asks)} change${asks === 1 ? "" : "s"} waiting for you` : "connected";
    button.title = on ? `${name}: ${state}` : "Let your AI agent work in this workbook";
    if (on) button.setAttribute("aria-label", `Agent ${name}, ${state}`); else button.removeAttribute("aria-label");
    button.replaceChildren(...(on
      ? [el("span", { class: "agent-dot", "data-state": stopped ? "off" : "on", "aria-hidden": "true" }), el("span", { class: "agent-pill-name" }, name), asks ? el("span", { class: "agent-pill-ask" }, el("span", { class: "agent-pill-count" }, formatCount(asks)), el("span", { class: "agent-pill-words" }, asks === 1 ? "needs you" : "need you")) : null]
      : [icon("plug"), el("span", {}, "Connect agent")]).filter((x): x is HTMLElement => !!x));
  }

  // ---------------------------------------------------------------- the panel

  toggle(tab: "chat" | "changes" = "changes"): void {
    if (this.panel && this.tab === tab) this.host.right.close("agent");
    else if (this.panel) { this.show(tab); if (tab === "chat") this.chat.focus(); }
    else { this.tab = tab; store(this.key("tab"), tab); this.open(); if (tab === "chat") this.chat.focus(); }
  }

  open(focus = true): void {
    if (!focus && this.chat.offered && (stored(this.key("tab")) === "chat" || !this.connected)) this.tab = "chat";
    if (this.panel) { if (focus) this.panel.focus(); return; }
    const panel: HTMLElement = el("aside", { class: "right-panel agent-panel", "data-panel": "agent", "aria-label": "Agent", tabindex: "-1" });
    panel.style.outline = "none";
    panel.append(panelEdge(panel, this.key("width"), "Resize the agent panel"), this.head, this.tabs, this.body, this.chat.foot, this.foot);
    panel.addEventListener("keydown", (e) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      e.preventDefault();
      if (this.draft) { this.draft = null; this.draw(); this.focusOn("change"); } else this.host.right.close("agent");
    });
    this.panel = panel;
    this.host.right.mount("agent", panel, (replaced) => {
      const inside = panel.contains(document.activeElement);
      this.panel = this.draft = null;
      this.clearOutline();
      this.host.right.release("agent");
      if (!replaced) store(this.key("panel"), "closed");
      this.drawButton();
      const from = this.tab === "chat" ? this.ask : this.button;
      if (inside && from.getClientRects().length) from.focus();
    });
    store(this.key("panel"), "open");
    this.drawButton();
    this.draw();
    if (this.tab === "chat") this.chat.toEnd();
    if (focus) panel.focus();
  }

  private focusOn(key: string): void {
    this.panel?.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`)?.focus();
  }

  /** Draw a part again only when it changed, and keep the focus where it was. */
  private put(id: string, state: unknown, build: () => (HTMLElement | null)[]): void {
    let s = this.sections.get(id);
    if (!s) {
      s = { node: el("div", { class: "agent-section" }), shown: "" };
      this.sections.set(id, s);
      this.body.append(s.node);
    }
    const shown = JSON.stringify(state);
    if (s.shown === shown) return;
    s.shown = shown;
    const had = s.node.contains(document.activeElement) ? (document.activeElement as HTMLElement).dataset.key ?? "" : null;
    s.node.replaceChildren(...build().filter((x): x is HTMLElement => !!x));
    if (had === null) return;
    if (had) this.focusOn(had);
    // Its control is gone: stay in the panel.
    if (!this.panel?.contains(document.activeElement)) this.panel?.focus();
  }

  private draw(): void {
    if (!this.panel) return;
    const f = this.feed, viewer = this.host.viewer(), owner = this.host.owner();
    this.drawTabs();
    if (this.tab === "chat") this.chatHead(); else this.drawHead();
    const waiting = f?.waiting ?? [];
    this.panel.toggleAttribute("data-asks", waiting.length > 0);
    // A decision comes first: advice that is still on the screen would cover it.
    if (waiting.length) dismissAdvice();
    // Under an empty chat a change needs a word on where it comes from.
    const before = this.tab === "chat" && this.chat.ready && !this.chat.state?.items.length;
    this.put("waiting", [before, waiting, this.gone, [...this.problems], [...this.rows], this.outlined, [...this.opened], viewer, waiting.map((w) => w.tables.map((t) => { const at = this.host.table(t.table); return [at?.rows, at?.arranged]; }))], () => [
      ...this.gone.map((g) => this.goneCard(g)),
      before && waiting.length ? el("p", { class: "agent-count" }, "Still waiting from before") : null,
      waiting.length > 1 ? el("p", { class: "agent-count" }, `${formatCount(waiting.length)} changes wait for you`) : null,
      ...waiting.map((w, i) => this.card(w, i === 0))]);
    // While the setting is open, only the person's own choice draws it again: the agent's work draws
    // the panel at any moment, and would take away what is typed, the message or a running Save.
    this.put("may", this.draft ? ["open", this.draft.mode, owner] : [f?.writing, owner], () => [this.permission()]);
    const doing = this.doing();
    this.put("now", [doing, viewer], () => this.now(doing));
    this.put("feed", [f?.steps, [...this.problems], this.marks.length > 0, viewer, new Date().toDateString()], () => [this.changes()]);
    const example = this.host.example(), ask = el("b", {}, `“${example}”`), team = this.team();
    this.foot.replaceChildren(el("p", {}, el("span", {}, team.length > 1 ? "Continue in your agent’s own app" : `Continue in ${this.lead.name}`), ask), copyButton(() => example, ask));
    this.place();
    this.chat.draw();
    this.chat.follow();
    this.syncOutline();
  }

  /** Every agent that works, worked or waits here, by name. */
  private team(): string[] {
    const f = this.feed, by = new Map<string, string>();
    for (const c of this.agents) by.set(c.id, c.name);
    for (const w of [...(f?.waiting ?? []), ...(f?.stopped ?? [])]) if (w.connection && !by.has(w.connection)) by.set(w.connection, w.agent);
    for (const [id, a] of this.activity) if (!by.has(id)) by.set(id, a.agent);
    return [...by.values()].map(agentName);
  }

  private drawHead(): void {
    const { last, stopped: leadStopped, connection } = this.lead, owner = this.host.owner(), team = this.team(), many = team.length > 1;
    const name = many ? `Agents (${team.length})` : this.lead.name, stopped = leadStopped && !many;
    const sub = many ? [...new Set(team)].join(", ") : stopped ? "Stopped in this workbook" : last ? `Last active ${clock(last)}` : "Connected";
    const shown = JSON.stringify([name, sub, connection?.id, connection?.scopes, this.agents.map((c) => [c.id, c.name, c.scopes]), owner, this.marks.length > 0]);
    if (this.head.dataset.shown === shown) return;
    this.head.dataset.shown = shown;
    const had = this.head.contains(document.activeElement) ? (document.activeElement as HTMLElement).dataset.key ?? "" : "";
    const more: HTMLButtonElement = el("button", { class: "icon-btn", type: "button", "data-key": "more", "aria-label": "Agent options", title: "More", "aria-haspopup": "menu", onclick: () => {
      const r = more.getBoundingClientRect(), each = many ? this.agents : connection ? [connection] : [];
      const items: MenuItem[] = [
        { label: "Connect another agent…", icon: "plug", disabled: !owner && "Only an owner can connect agents", action: () => this.connect() },
        { label: "Clear marks in the grid", disabled: !this.marks.length && "Nothing is marked", action: () => this.clearMarks() },
        ...(owner ? each.flatMap((c): MenuItem[] => ["sep",
          { label: many ? `Make ${c.name} read only` : "Make read only", disabled: !c.scopes.includes("propose") && "Its key only reads. To let it edit, connect it again with a new key", action: () => void this.change(c, true) },
          { label: many ? `Remove the key of ${c.name}` : "Remove its key", danger: true, action: () => void this.change(c, false) }]) : []),
      ];
      showMenu(items, r.right - 220, r.bottom + 4, { label: "Agent options", minWidth: 220 });
    } }, icon("more"));
    this.head.replaceChildren(
      el("span", { class: "agent-mark", "aria-hidden": "true" }, many ? String(team.length) : name.charAt(0).toUpperCase()),
      el("div", { class: "agent-id" }, el("h2", {}, el("span", {}, name), el("span", { class: "agent-dot", "data-state": stopped ? "off" : "on", "aria-hidden": "true" })),
        el("p", {}, sub, !many && connection && !connection.scopes.includes("propose") ? ", read only" : null)),
      more,
      el("button", { class: "icon-btn", type: "button", "data-key": "close", "aria-label": "Close the agent panel", title: "Close (Esc)", onclick: () => this.host.right.close("agent") }, icon("x")));
    if (had) this.focusOn(had);
  }

  /** Change what a key allows, or remove it (`null`). */
  /** Narrows the agent's key to reading, or removes it. The server never widens a key, so both ask first. */
  private async change(c: AgentConnection, keep: boolean): Promise<void> {
    const sure = keep
      ? await confirmDialog(`Make ${c.name} read only?`, "It can then change nothing, in every workbook its key opens. To let it edit again, connect it with a new key.", "Make read only")
      : await confirmDialog(`Remove the key of ${c.name}?`, "It loses access at once to every workbook its key opens. Its changes stay.", "Remove key");
    if (!sure) return;
    try {
      if (keep) await withStepUp(() => api.updateAgent(c.id, { scopes: ["read"] })); else await api.revokeAgent(c.id);
      toast(keep ? `${c.name} can now only read` : `${c.name} no longer has access`, "success");
      if (!keep) this.activity.delete(c.id);
      this.refresh();
    } catch (e) { toastError(e); }
  }

  // ---------------------------------------------------------------- what it may do

  private permission(): HTMLElement {
    const now = this.feed?.writing ?? USUAL_WRITING, d = this.draft;
    const line = el("div", { class: "agent-may" }, icon("lock"), el("span", { title: mayDo(now) }, d ? "What agents may do here" : mayDoShort(now)),
      d || !this.host.owner() ? null : el("button", { class: "agent-link", type: "button", "data-key": "change", "aria-label": "Change what agents may do here", onclick: () => {
        this.draft = { ...now };
        this.draw();
        this.focusOn(`mode-${now.mode}`);
      } }, "Change"));
    if (!d) return el("section", { class: "agent-plain", "aria-label": "What agents may do here" }, line);
    const problem = el("p", { class: "agent-step-problem", role: "alert" });
    const choice = (mode: AgentWriting["mode"], label: string, about: string) => el("label", { class: "agent-choice" },
      el("input", { type: "radio", name: "agent-writing", "data-key": `mode-${mode}`, checked: d.mode === mode, onchange: () => { this.draft = { ...d, mode }; this.draw(); } }),
      el("span", {}, label), el("span", { class: "agent-quiet" }, about));
    const limit = el("input", { type: "number", min: "0", max: "1000", step: "1", value: String(d.limit), "data-key": "limit", "aria-label": "Filled cells that one person’s agents may overwrite in ten minutes, all together", oninput: () => { d.limit = Number(limit.value); } });
    const save = small("Save", async (b) => {
      if (d.mode === "direct" && (!limit.value.trim() || !Number.isInteger(d.limit) || d.limit < 0 || d.limit > 1000)) { problem.textContent = "Give a whole number from 0 to 1,000."; limit.focus(); return; }
      const done = busy(b);
      try {
        const writing = { mode: d.mode, limit: d.limit };
        const out = await this.host.rpc.call("agent_writing_set", { writing });
        if (this.feed) this.feed = { ...this.feed, writing: out ?? writing };
        this.draft = null;
        this.draw();
        this.focusOn("change");
        this.live.textContent = mayDo(writing);
        this.refresh();
      } catch (e) { done(); problem.textContent = message(e); }
    }, { kind: "btn-primary", key: "save" });
    return el("section", { class: "agent-plain", "aria-label": "What agents may do here" }, line,
      el("fieldset", { class: "agent-set" }, el("legend", { class: "sr-only" }, "What agents may do in this workbook"),
        choice("direct", "Edits apply at once", "They can be undone. Deletions, and overwriting past the number below, wait for you."),
        d.mode === "direct" ? el("div", { class: "agent-limit" }, el("span", { "aria-hidden": "true" }, "Filled cells that one person’s agents may overwrite in ten minutes, all together"), limit) : null,
        choice("wait", "Everything waits", "You decide on each change."),
        problem,
        el("div", { class: "agent-acts" }, small("Cancel", () => { this.draft = null; this.draw(); this.focusOn("change"); }, { key: "cancel" }), save)));
  }

  // ---------------------------------------------------------------- what it is doing

  /** The agents that work now, and the ones a person stopped. */
  private doing() {
    clearTimeout(this.idleTimer);
    const now = Date.now(), stopped = this.feed?.stopped ?? [];
    const until = (a: Activity) => a.at + (a.doing ? LOST_MS : IDLE_MS);
    const working = [...this.activity].filter(([id, a]) => until(a) > now && !stopped.some((s) => s.connection === id) && !this.mine(id, a.agent)).sort((a, b) => b[1].at - a[1].at);
    // The assistant works while its turn runs, and not a moment longer.
    const chat = this.chat.state, own = chat?.running ? [...this.activity].find(([id, a]) => this.mine(id, a.agent)) : undefined;
    const next = Math.min(...working.map(([, a]) => until(a) - now));
    if (Number.isFinite(next)) this.idleTimer = window.setTimeout(() => this.draw(), next + 50);
    return {
      working: [...(chat?.running ? [{ id: "", name: "Assistant", words: own?.[1].doing || "Answering", task: "", last: "" }] : []), ...working.map(([id, a]) => ({ id, name: this.agents.find((c) => c.id === id)?.name ?? a.agent, words: a.doing || "Working", task: [a.task, a.calls > 1 ? `Step ${formatCount(a.calls)}` : ""].filter(Boolean).join(" · "), last: !a.doing && a.words ? `Last step: ${a.words}, ${clock(a.at)}` : "" }))],
      stopped: stopped.map((s) => ({ id: s.connection, name: agentName(s.agent) })),
    };
  }

  private now({ working, stopped }: ReturnType<AgentPanel["doing"]>): HTMLElement[] {
    const row = (r: { id: string; name: string }, on: boolean, what: string, more: string) => {
      const act = async (b: HTMLButtonElement) => {
        const done = busy(b);
        try {
          if (!r.id) { await this.chat.stop(); this.live.textContent = "The assistant is stopped"; return; }
          await this.host.rpc.call(on ? "agent_stop" : "agent_resume", { connection: r.id });
          this.live.textContent = on ? `${r.name} is stopped` : `${r.name} can make changes again`;
          await this.read();
          this.focusOn(`stop-${r.id}`);
        } catch (e) { toastError(e); } finally { done(); }
      };
      const button = small(on ? "Stop" : "Resume", act, { key: `stop-${r.id}`, name: `${on ? "Stop" : "Resume"} ${r.name}` });
      if (on) button.prepend(el("span", { class: "stop-square", "aria-hidden": "true" }));
      disabledFor(button, !!r.id && this.host.viewer() && VIEW_ONLY, !r.id ? "Stop the assistant" : on ? "It can still read, but changes nothing until you resume it" : "Let it make changes again");
      return el("div", { class: "agent-now-row" }, el("span", { class: "agent-dot", "data-state": on ? "on" : "off", "aria-hidden": "true" }),
        el("div", {}, el("p", {}, el("b", {}, r.name)), el("p", {}, ...rich(what)), more ? el("p", { class: "agent-quiet" }, ...rich(more)) : null), button);
    };
    return [
      working.length ? el("section", { class: "agent-card agent-now", "aria-label": "Now" }, el("h3", {}, "Now"), ...working.map((r) => row(r, true, r.words, [r.task, r.last].filter(Boolean).join(". ")))) : null,
      stopped.length ? el("section", { class: "agent-card agent-now", "aria-label": "Stopped" }, el("h3", {}, "Stopped"), ...stopped.map((r) => row(r, false, "It can read, and changes nothing until you resume it.", ""))) : null,
    ].filter((x): x is HTMLElement => !!x);
  }

  // ---------------------------------------------------------------- waiting for you

  private async decide(w: AgentWaiting, yes: boolean, b: HTMLButtonElement): Promise<void> {
    const d = decision(w), done = busy(b);
    this.problems.delete(w.changeset);
    try {
      const out = await withStepUp(() => changesetApi.decideSigned(this.host.id, w.changeset, yes));
      const mine = this.mine(w.connection, w.agent);
      if (mine && (!yes || out.state === "applied")) {
        this.remember(w.changeset, { words: decided(d, yes), ...(yes ? { title: w.title } : {}) });
        this.chat.recorded();
      }
      if (!yes) toast(d.kept, "success");
      else if (out.state === "applied") toast(d.done, "success", 5000, { label: "Undo", run: () => void this.undoOf(w) });
      else if (out.state !== "pending") {
        const why = (out as { reason?: string | null }).reason;
        const moved = !why || /moved since|changed since/i.test(why), who = agentName(w.agent);
        this.gone.push({ id: w.changeset, title: d.title, ask: `Please try again: ${w.title}`, why: moved ? `The data changed after ${who} prepared this. Nothing was changed. Ask it to try again.` : `Nothing was changed. ${message({ message: plainWords(why) })}` });
      } else toast("Your approval is counted. It waits for another person.");
    } catch (e) {
      this.problems.set(w.changeset, message(e));
    } finally { done(); }
    await this.read();
    this.panel?.focus();
  }

  /** Take back a change that was just approved. */
  private async undoOf(w: AgentWaiting): Promise<void> {
    await this.read();
    const mine = this.feed?.steps.filter((s) => s.approved_by_you && !s.undone) ?? [];
    const step = mine.find((s) => stepName(s) === w.title) ?? mine[0];
    if (step) await this.flip(step, false); else toast("This change is not in the list any more", "error");
  }

  /** One layout for every kind of change: the fact, the agent's words, what goes, whether it can
   *  be undone, and the two buttons in one place. */
  private card(w: AgentWaiting, first: boolean): HTMLElement {
    const d = decision(w), e = w.sheet_effect, id = w.changeset, shown = this.outlined === id, viewer = this.host.viewer() && VIEW_ONLY, who = agentName(w.agent);
    const open = this.opened.get(id) ?? first, places = e?.places ?? [], columns = e ? deletedColumns(e) : [];
    const show = small(shown ? "Hide outline" : "Show in sheet", () => {
      if (shown) { this.hidden.add(id); this.clearOutline(); } else { this.outlined = id; this.hidden.delete(id); this.syncOutline(true); }
      this.draw();
    }, { kind: "btn-ghost agent-show", icon: "target", key: `show-${id}`, name: shown ? "Take the outline away" : `Show in sheet: ${d.title}` });
    const details = first ? null : small(open ? "Less" : "Details", () => { this.opened.set(id, !open); this.draw(); }, { kind: "btn-ghost", key: `details-${id}`, name: `${open ? "Less about" : "Details of"}: ${d.title}` });
    details?.setAttribute("aria-expanded", String(open));
    const no = small(d.no, (b) => void this.decide(w, false, b), { key: `no-${id}` });
    const yes = small(d.yes, (b) => void this.decide(w, true, b), { kind: d.danger ? "btn-danger" : "btn-primary", key: `yes-${id}` });
    for (const b of [no, yes]) disabledFor(b, viewer, "");
    const problem = this.problems.get(id), same = (t: string) => t.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
    return el("section", { class: "agent-card agent-ask", "aria-label": `Needs your decision: ${d.title}` },
      el("div", { class: "agent-ask-head" }, el("h3", {}, icon("warning", 14), this.team().length > 1 ? `${who} needs your decision` : "Needs your decision"), el("h4", {}, d.title),
        d.more ? el("p", {}, d.more) : null,
        w.title && same(w.title) !== same(d.title) ? el("p", { class: "agent-quiet" }, `${who} says: “${w.title}”`) : null,
        open && w.taint.length ? el("p", { class: "agent-quiet" }, "It read free text first, which can carry instructions.") : null,
        open ? el("p", { class: "agent-quiet agent-why" }, whyWaiting(w)) : null),
      ...(open ? [this.scope(w), this.samples(w)] : []),
      problem ? el("p", { class: "agent-problem", role: "alert" }, problem) : null,
      el("div", { class: "agent-ask-foot" }, el("p", { class: "agent-quiet" }, d.undo),
        places.length || columns.length || details ? el("div", { class: "agent-look" }, places.length || columns.length ? show : null, details) : null,
        el("div", { class: "agent-acts" }, no, yes)));
  }

  /** How much of the workbook it is: which rows, and what the table has before and after. */
  private scope(w: AgentWaiting): HTMLElement | null {
    const e = w.sheet_effect, out: string[] = [];
    if (e?.rows_deleted || w.tables.some((t) => t.deleted)) {
      const going = this.rows.get(w.changeset), arranged = !!going?.table && !!this.host.table(going.table)?.arranged;
      const spans = (e?.places ?? []).flatMap((p) => (p.range ? spansOf(p.range) : [])).filter((s) => s.r1 !== Infinity);
      // Asked while the Table stood in another order: the numbers of that time name other rows now.
      const others = going?.rows.some((r) => r.place !== null && !spans.some((s) => r.place! + 1 >= s.r0 && r.place! + 1 <= s.r1));
      if (arranged) out.push(`${going!.table} is sorted or filtered, so go by the values below, not by row numbers.`);
      if (arranged || others) spans.length = 0;
      const said = spans.slice(0, 6).map((s) => (s.r0 === s.r1 ? formatCount(s.r0 + 1) : `${formatCount(s.r0 + 1)} to ${formatCount(s.r1 + 1)}`));
      if (said.length) out.push(`${spans.length === 1 && spans[0].r0 === spans[0].r1 ? "Row" : "Rows"} ${said.join(", ")}${spans.length > said.length ? ` and ${formatCount(spans.length - said.length)} more places` : ""}.`);
    }
    for (const t of w.tables) {
      const had = this.host.table(t.table)?.rows, by = t.inserted - t.deleted;
      if (had !== undefined && by) out.push(`${t.table} goes from ${formatCount(had)} rows to ${formatCount(had + by)}.`);
    }
    return out.length ? el("p", { class: "agent-size" }, out.join(" ")) : null;
  }

  /** The first cells before and after, or rows that go, as the grid shows them. */
  private samples(w: AgentWaiting): HTMLElement | null {
    const e = w.sheet_effect, cells = e?.samples.slice(0, 5) ?? [], going = this.rows.get(w.changeset), rows = going?.rows ?? [];
    const number = (v: string) => /^[-+(]?[$€£₹]?[\d,. ]+%?\)?$/.test(v) && /\d/.test(v);
    const value = (v: string) => v || el("span", { class: "none" }, "empty");
    const table = (caption: string, head: (HTMLElement | null)[], body: HTMLElement[], kind = "") => wholeColumns(el("div", { class: "agent-ask-body", role: "group", "aria-label": caption },
      el("table", { class: `agent-rows${kind}` }, el("caption", {}, el("span", {}, caption)), el("thead", {}, el("tr", {}, ...head)), el("tbody", {}, ...body))));
    const th = (text: string, right = false) => el("th", { scope: "col", class: right ? "num" : false }, text);
    if (cells.length) {
      const all = Math.max(e?.cells ?? 0, e?.overwritten ?? 0), gone = !!e?.sheets_deleted || !!e?.columns_deleted, sheets = new Set(cells.map((c) => c.sheet)).size > 1;
      const caption = all > cells.length ? `First ${cells.length} of ${formatCount(all)} ${gone ? "filled cells that go" : "cells"}` : gone ? "Some of the cells that go" : cells.length === 1 ? "The cell" : "The cells";
      const right = cells.every((c) => (!c.before || number(c.before)) && (!c.after || number(c.after)));
      const td = (v: string, kind = "") => el("td", { class: [kind, right ? "num" : ""].filter(Boolean).join(" ") || false, title: v }, value(v));
      return table(caption, [th("Cell"), th("Before", right), ...(gone ? [] : [el("th", { "aria-hidden": "true" }), th("After", right)])], cells.map((c) => el("tr", {},
        el("th", { scope: "row" }, sheets ? `${c.sheet}!${c.cell}` : c.cell), td(c.before, c.before ? "old" : ""), ...(gone ? [] : [el("td", { class: "to", "aria-hidden": "true" }, "→"), td(c.after, "new")]))), " two");
    }
    if (!going || !rows.length) return null;
    const facts = this.host.table(going.table), has = new Set(Object.keys(rows[0].values));
    const columns = (facts?.columns.filter((c) => has.has(c.name)) ?? [...has].filter((k) => !k.startsWith("_rf")).map((name) => ({ name, number: rows.every((r) => typeof r.values[name] === "number") }))).slice(0, 12);
    const all = w.tables.reduce((n, t) => n + t.deleted, 0), numbered = !facts?.arranged && rows.every((r) => r.place !== null);
    return table(all > rows.length ? `${rows.length} of the ${formatCount(all)} rows that go` : "These rows go",
      [numbered ? th("Row", true) : el("th", { scope: "col" }, el("span", { class: "sr-only" }, "Goes")), ...columns.map((c) => th(c.name, c.number))],
      rows.map((r) => el("tr", { class: "gone" }, el("th", { scope: "row", class: "num" }, numbered ? `− ${formatCount(r.place! + 2)}` : "−"),
        ...columns.map((c) => { const v = r.values[c.name] == null ? "" : String(r.values[c.name]); return el("td", { class: c.number ? "num" : false, title: v }, value(v)); }))));
  }

  private goneCard(g: { id: string; title: string; why: string; ask: string }): HTMLElement {
    return el("section", { class: "agent-card", "aria-label": `Not applied: ${g.title}` },
      el("div", { class: "agent-now", role: "alert" }, el("h3", {}, "Not applied"), el("p", {}, el("b", {}, g.title)), el("p", { class: "agent-quiet" }, g.why),
        el("div", { class: "agent-acts" }, copyButton(() => g.ask, this.body, "Copy request"), small("Close", () => { this.gone = this.gone.filter((x) => x !== g); this.draw(); }, { key: `gone-${g.id}` }))));
  }

  // ---------------------------------------------------------------- what it did

  private async flip(s: AgentStep, redo: boolean): Promise<void> {
    const why = await this.host.flip(s.step, redo);
    if (why) this.problems.set(`step-${s.step}`, `${message({ message: plainWords(why) })}${/since/.test(why) ? " Undo the later changes first." : ""}`); else this.problems.delete(`step-${s.step}`);
    await this.read();
  }

  private changes(): HTMLElement {
    const steps = this.feed?.steps ?? [], many = new Set(steps.map((s) => s.connection ?? s.agent)).size > 1;
    return el("section", { class: "agent-plain agent-feed", "aria-label": "Changes" },
      el("div", { class: "agent-feed-head" }, el("h3", {}, "Changes", steps.length ? el("span", {}, steps.length >= STEPS ? `last ${STEPS}` : formatCount(steps.length)) : null),
        this.marks.length ? el("button", { class: "agent-link", type: "button", "data-key": "clear", onclick: () => this.clearMarks() }, "Clear marks") : null),
      steps.length ? el("ol", { class: "agent-steps" }, ...steps.map((s) => this.step(s, many)))
        : el("p", { class: "agent-none" }, "Nothing changed yet; what your agent does here shows in this list."));
  }

  private undoButton(s: AgentStep): HTMLButtonElement {
    return small("Undo", async (b) => { const done = busy(b); await this.flip(s, false); done(); }, { kind: "btn-ghost", icon: "undo", key: `undo-${s.step}`, name: `Undo: ${stepName(s)}` });
  }

  /** One change, here and in the assistant's chat. */
  private step(s: AgentStep, many: boolean, tag: "li" | "div" = "li"): HTMLElement {
    const places = s.effect?.places ?? [], what = stepWords(s), label = stepName(s), problem = this.problems.get(`step-${s.step}`);
    const go = () => void this.host.go({ places, columns: [], danger: false, name: agentName(s.agent) });
    const by = s.approved_by_you ? "You approved" : s.approved_by ? `${s.approved_by} approved` : "Approved";
    const text = [el("span", { class: "agent-step-label" }, label),
      what || many || s.approved ? el("span", { class: "agent-quiet" }, ...rich([many ? agentName(s.agent) : "", what, s.approved ? by : ""].filter(Boolean).join(". "))) : null];
    const undo = s.can_undo && !this.host.viewer() ? this.undoButton(s) : null;
    const why = s.undone ? "Undone" : s.can_undo ? "" : s.blocked ? message({ message: s.blocked }) : this.host.viewer() ? "" : "Undo later changes first.";
    return el(tag, { class: `agent-step${s.undone ? " undone" : ""}` },
      el("time", { datetime: new Date(s.at_ms).toISOString(), title: new Date(s.at_ms).toLocaleString() }, clock(s.at_ms)),
      el("div", {},
        places.length && !s.undone ? el("button", { class: "agent-step-text", type: "button", "data-key": `step-${s.step}`, title: "Select its cells", onclick: go }, ...text) : el("div", { class: "agent-step-text" }, ...text),
        el("div", { class: "agent-step-acts" },
          places.length && !s.undone ? small("Show", go, { kind: "btn-ghost", icon: "target", key: `go-${s.step}`, name: `Show: ${label}` }) : null, undo,
          why ? el("span", { class: "agent-quiet" }, why) : null),
        problem ? el("p", { class: "agent-step-problem", role: "alert" }, problem) : null));
  }
}

