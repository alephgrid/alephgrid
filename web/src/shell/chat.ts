// The chat with the built-in assistant, in the agent panel. The server holds the conversation and
// sends what changes as events; this draws it. What the assistant writes is text: it is set in
// paragraphs, lists and tables, addresses become buttons, and links and pictures stay words, so
// that nothing it says can make the browser fetch an address.

import { couldNot, didWords, doingWords, plainWords, spansOf } from "../agentwords";
import type { Rpc } from "../api";
import { icon } from "../icons";
import type { AssistantItem, AssistantLook, AssistantState, AssistantUpdate } from "../protocol";
import { busy, el, toastError } from "../ui";
import { whatIsSent } from "./assistantsettings";

const PROVIDERS: Record<string, string> = { anthropic: "Anthropic" };
export const providerName = (id?: string): string => PROVIDERS[id ?? "anthropic"] ?? "the provider";

export interface ChatHost {
  rpc: Rpc;
  owner: () => boolean;
  /** Questions that make sense for this workbook. */
  examples: (writes: boolean) => string[];
  look: () => AssistantLook;
  /** Select cells. */
  go: (sheet: string, range: string) => void;
  /** Whether a word before `!` is a sheet of this workbook. */
  sheet: (name: string) => string | undefined;
  settings: () => void;
  /** The state is another one: the panel's head and the button follow. */
  changed: () => void;
  say: (text: string) => void;
  /** Go to the change that waits. */
  waiting: () => void;
  /** Open the list of changes. */
  changes: () => void;
  /** A change in the agent feed: its row there, and whether it still stands. */
  record: (step: number) => { row: () => HTMLElement; stands: boolean; /** All it draws. */ shown: string } | undefined;
  /** What came of a change that no longer waits, once that is known. */
  outcome: (changeset: string) => { words: string; undo?: HTMLElement } | undefined;
  /** A value this workbook keeps in the browser. */
  keep: (name: string, value?: string) => string | null;
}

const KEY_REFUSED = /does not accept this key/i;
const message = (e: unknown): string => { const m = (e as Error).message; return `${m.charAt(0).toUpperCase()}${m.slice(1)}${/[.!?]$/.test(m) ? "" : "."}`; };

// ------------------------------------------------------------------ text

type Go = (sheet: string, range: string) => HTMLElement | null;
const INLINE = /(`[^`\n]+`|\*\*[^*\n]+\*\*|(?:'[^'\n]{1,31}'|[\p{L}\p{N}_.]{1,31})![A-Z]{1,3}\d+(?::[A-Z]{1,3}\d+)?(?!\w))/u;
const PLACE = /^(?:'([^']+)'|([\p{L}\p{N}_.]+))!([A-Z]{1,3}\d+(?::[A-Z]{1,3}\d+)?)$/u;

function inline(text: string, go: Go): (string | HTMLElement)[] {
  return text.split(INLINE).filter(Boolean).map((part) => {
    const code = /^`(.+)`$/.exec(part), place = PLACE.exec(code ? code[1] : part);
    if (place) { const b = go(place[1] ?? place[2], place[3]); if (b) return b; }
    if (code) return el("code", {}, code[1]);
    const bold = /^\*\*(.+)\*\*$/.exec(part);
    return bold ? el("strong", {}, ...inline(bold[1], go)) : part;
  });
}

/** The few forms an answer uses: paragraphs, lists, tables and blocks of code. */
export function answer(text: string, go: Go): HTMLElement[] {
  const lines = text.replace(/\r/g, "").split("\n"), out: HTMLElement[] = [];
  const cells = (l: string) => l.trim().replace(/^\||\|$/g, "").split("|").map((c) => c.trim());
  for (let i = 0; i < lines.length;) {
    const l = lines[i];
    if (!l.trim()) { i++; continue; }
    if (/^\s*```/.test(l)) {
      const from = ++i;
      while (i < lines.length && !/^\s*```/.test(lines[i])) i++;
      out.push(el("pre", { tabindex: "0" }, lines.slice(from, i).join("\n")));
      i++;
    } else if (l.includes("|") && /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(lines[i + 1] ?? "") && lines[i + 1].includes("-")) {
      const head = cells(l), rows: string[][] = [];
      for (i += 2; i < lines.length && lines[i].includes("|"); i++) rows.push(cells(lines[i]));
      const right = head.map((_, c) => rows.length > 0 && rows.every((r) => !r[c] || /^[-+(]?[$€£₹]?[\d,. ]+%?\)?$/.test(r[c])));
      out.push(el("div", { class: "agent-ask-body chat-table", tabindex: "0", role: "group", "aria-label": "Table" }, el("table", { class: "agent-rows" },
        el("thead", {}, el("tr", {}, ...head.map((h, c) => el("th", { scope: "col", class: right[c] ? "num" : false }, ...inline(h, go))))),
        el("tbody", {}, ...rows.map((r) => el("tr", {}, ...head.map((_, c) => el("td", { class: right[c] ? "num" : false, title: r[c] ?? "" }, ...inline(r[c] ?? "", go)))))))));
    } else if (/^\s*([-*•]|\d+[.)])\s+/.test(l)) {
      const ordered = /^\s*\d/.test(l), items: string[] = [];
      for (; i < lines.length && lines[i].trim(); i++) {
        const m = /^\s*(?:[-*•]|\d+[.)])\s+(.*)$/.exec(lines[i]);
        if (m) items.push(m[1]); else items[items.length - 1] += ` ${lines[i].trim()}`;
      }
      out.push(el(ordered ? "ol" : "ul", {}, ...items.map((t) => el("li", {}, ...inline(t, go)))));
    } else {
      const from = i;
      while (i < lines.length && lines[i].trim() && !/^\s*(```|[-*•]\s|\d+[.)]\s)/.test(lines[i])) i++;
      if (i === from) i++;
      out.push(el("p", {}, ...inline(lines.slice(from, i).map((x) => x.replace(/^#{1,6}\s+/, "")).join(" "), go)));
    }
  }
  return out;
}

// ------------------------------------------------------------------ the chat

export class Chat {
  state: AssistantState | null = null;
  readonly body = el("div", { class: "chat-body" });
  /** The changes that wait, drawn by the panel, stand after the conversation. */
  readonly slot = el("div", { class: "agent-section" });
  readonly foot = el("form", { class: "chat-foot" });
  private lines = el("div", { class: "chat-lines", role: "log", "aria-label": "Conversation", "aria-live": "off" });
  private intro = el("div", { class: "chat-intro" });
  private nodes = new Map<number, HTMLElement>();
  /** Changes that wait now (null: not read yet), those seen waiting, and those a person has decided since. */
  private open: Set<string> | null = null;
  private seen = new Set<string>();
  private decided = new Set<string>();
  private asked = 0;
  /** The end is in view, and stays there while more arrives. */
  private stuck = true;
  /** Where following left it. */
  private left = -1;
  /** When the person last moved something in it. */
  private moved = -1e9;
  private frame = 0;
  private dirty = new Set<number>();
  private last = "";
  private problem = el("p", { class: "agent-step-problem", role: "alert", id: "chat-problem" });
  private input: HTMLTextAreaElement = el("textarea", { rows: "1", placeholder: "Ask about this workbook", "aria-label": "Message to the assistant", "aria-describedby": "chat-problem", "data-key": "chat-input" });
  private button: HTMLButtonElement = el("button", { class: "btn btn-small btn-primary", type: "submit", "data-key": "chat-send" }, "Send");
  /** Where a message goes, said beside the box at all times. */
  private sentTo = el("span", {});
  private sentAll = el("p", { id: "chat-sent", hidden: true });
  private sentMore: HTMLButtonElement = el("button", { class: "agent-link", type: "button", "aria-expanded": "false", "aria-controls": "chat-sent", onclick: () => {
    this.sentAll.hidden = !this.sentAll.hidden;
    this.sentMore.setAttribute("aria-expanded", String(!this.sentAll.hidden));
  } }, "What is sent");
  /** What the last turn left, under it. */
  private sum = el("p", { class: "chat-sum" });
  private learning = false;

  /** The workbook closed: what listens on the page stops. */
  private gone = new AbortController();
  dispose(): void { this.gone.abort(); }

  constructor(private host: ChatHost) {
    this.body.append(this.intro, this.lines, this.slot);
    // The panel's body scrolls, and holds this one while the chat is shown. Only a scroll by the
    // person lets go of the end; one that the page makes as its content changes does not.
    const mine = (e: Event) => { if (e.target instanceof Node && this.body.parentElement?.contains(e.target)) this.moved = e.timeStamp; };
    for (const t of ["wheel", "touchmove", "pointerdown", "keydown"]) document.addEventListener(t, mine, { capture: true, passive: true, signal: this.gone.signal });
    document.addEventListener("scroll", (e) => {
      if (e.target !== this.body.parentElement) return;
      if (this.near()) this.stuck = true; else if (e.timeStamp - this.moved < 1000 && Math.abs(this.body.parentElement!.scrollTop - this.left) >= 2) this.stuck = false;
    }, { capture: true, passive: true, signal: this.gone.signal });
    this.foot.append(this.problem, el("div", { class: "chat-box" }, this.input, this.button), el("div", { class: "chat-sent" }, this.sentAll, el("p", {}, this.sentTo, " ", this.sentMore)));
    this.foot.addEventListener("submit", (e) => { e.preventDefault(); if (this.state?.running) void this.stop(); else void this.send(this.input.value); });
    this.input.addEventListener("input", () => this.fit());
    this.input.addEventListener("keydown", (e) => {
      // Enter that ends a composition (Japanese, Chinese) is not a message.
      if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
      e.preventDefault();
      if (!this.state?.running) void this.send(this.input.value);
    });
  }

  /** The server lets this person use an assistant, here or once it is turned on. */
  get offered(): boolean { return !!this.state && this.state.off !== "server"; }
  get ready(): boolean { return !!this.state && !this.state.off && !!this.state.key; }
  /** The provider refused the key, and no other one was saved since. */
  get refused(): boolean {
    const said = this.state?.items.filter((i) => i.kind === "answer" || (i.kind === "notice" && i.problem)).at(-1);
    return !!this.ready && said?.kind === "notice" && KEY_REFUSED.test(said.text) && this.host.keep("key-changed") !== String(said.id);
  }
  /** Another key was saved: the refusal before it says nothing about this one. */
  keyChanged(): void {
    const said = this.state?.items.filter((i) => i.kind === "notice" && i.problem).at(-1);
    if (said) this.host.keep("key-changed", String(said.id));
  }

  /** The assistant's agent connection is made with its first call; the state read before that does
   *  not name it, and its steps would pass for another agent's. */
  async learn(): Promise<void> {
    if (this.learning || !this.state || this.state.connection) return;
    this.learning = true;
    const id = (await this.host.rpc.call("assistant_state").catch(() => null))?.connection;
    this.learning = false;
    if (id && this.state) { this.state.connection = id; this.host.changed(); }
  }

  async read(): Promise<void> {
    const turn = ++this.asked;
    const state = await this.host.rpc.call("assistant_state").catch(() => null);
    if (turn !== this.asked) return;
    this.state = state;
    this.nodes.clear();
    this.lines.replaceChildren();
    for (const i of state?.items ?? []) { if (i.kind === "step" && i.changeset) this.seen.add(i.changeset); this.put(i); }
    if (this.open) this.settle(this.open);
    this.draw();
    this.stuck = true;
    this.host.changed();
    this.follow();
  }

  /** The feed was read, or what came of a change: the steps that show it are drawn again. */
  recorded(): void {
    for (const i of this.state?.items ?? []) if (i.kind === "step" && (i.step !== undefined || (i.changeset && this.decided.has(i.changeset))) && this.nodes.get(i.id)?.dataset.shown !== this.recordOf(i)) this.put(i);
    this.draw();
  }

  /** What the feed says of a step now, to see whether it is drawn as it stands. */
  private recordOf(i: Extract<AssistantItem, { kind: "step" }>): string {
    const o = i.changeset && this.decided.has(i.changeset) ? this.host.outcome(i.changeset) : undefined;
    return `${i.step === undefined ? "" : this.host.record(i.step)?.shown ?? ""}|${o ? `${o.words}${o.undo ? " undo" : ""}` : ""}`;
  }

  /** A change that waited and is no longer in the feed has been decided. */
  settle(open: Set<string>): void {
    this.open = open;
    for (const id of open) this.seen.add(id);
    for (const i of this.state?.items ?? []) {
      if (i.kind !== "step" || i.state !== "waiting" || !i.changeset || open.has(i.changeset) || !this.seen.has(i.changeset) || this.decided.has(i.changeset)) continue;
      this.decided.add(i.changeset);
      this.put(i);
    }
  }

  focus(): void { (this.ready ? this.input : this.intro.querySelector<HTMLElement>("button") ?? this.body).focus(); }

  onUpdate(u: AssistantUpdate): void {
    const s = this.state;
    if (u.change === "reload" || !s) { void this.read(); return; }
    if (u.change === "running") {
      s.running = u.running;
      if (!u.running) { this.ended(); void this.learn(); }
      this.draw();
      this.host.changed();
    } else if (u.change === "text") {
      const i = s.items.find((x) => x.id === u.id);
      // A piece whose start was missed: the whole answer is read again.
      if (i?.kind !== "answer") { void this.read(); return; }
      i.text += u.text;
      this.dirty.add(u.id);
      this.frame ||= requestAnimationFrame(() => {
        this.frame = 0;
        for (const id of this.dirty) { const x = this.state?.items.find((y) => y.id === id); if (x) this.put(x); }
        this.dirty.clear();
        this.follow();
      });
    } else {
      const at = s.items.findIndex((x) => x.id === u.item.id);
      if (at < 0) s.items.push(u.item); else s.items[at] = u.item;
      this.put(u.item);
      if (u.item.kind === "step" && u.item.state !== "running") void this.learn();
      this.draw();
      if (u.item.kind === "notice") this.host.changed();
    }
    this.follow();
  }

  /** Said once the answer is complete: a reader does not want it word by word. */
  private ended(): void {
    const items = this.state?.items ?? [], end = items[items.length - 1];
    if (end?.kind === "answer") this.host.say(`Assistant: ${end.text.slice(0, 600)}`);
    else if (end?.kind === "notice") {
      this.host.say(this.noticeText(end));
      // Nothing came back: the question is there to send again.
      if (end.problem && items[items.length - 2]?.kind === "person" && !this.input.value) { this.input.value = this.last; this.fit(); }
    }
  }

  async send(text: string): Promise<void> {
    text = text.trim();
    if (!text || !this.ready || this.state!.running) return;
    this.problem.textContent = "";
    this.last = text;
    this.input.value = "";
    this.fit();
    this.state!.running = true;
    this.draw();
    try {
      await this.host.rpc.call("assistant_send", { text, look: this.host.look() });
      this.stuck = true;
      this.follow();
    } catch (e) {
      this.problem.textContent = message(e);
      if (!this.input.value) this.input.value = text;
      this.fit();
      await this.read();
    }
    this.input.focus();
  }

  async stop(): Promise<void> {
    const done = busy(this.button);
    try { await this.host.rpc.call("assistant_stop"); } catch (e) { this.problem.textContent = message(e); } finally { done(); this.draw(); }
  }

  async clear(): Promise<void> {
    try { await this.host.rpc.call("assistant_clear"); this.problem.textContent = ""; await this.read(); this.focus(); } catch (e) { toastError(e); }
  }

  async turn(on: boolean, b?: HTMLButtonElement): Promise<void> {
    const done = b && busy(b);
    try { await this.host.rpc.call("assistant_set", { on }); await this.read(); this.focus(); } catch (e) { toastError(e); } finally { done?.(); }
  }

  // ---------------------------------------------------------------- drawing

  private near(): boolean { const s = this.body.parentElement; return !s || s.scrollHeight - s.scrollTop - s.clientHeight < 80; }
  toEnd(): void { this.stuck = true; this.follow(); }
  /** Stay at the end, unless the person scrolled up to read. */
  follow(): void {
    // The slot has no box of its own.
    const s = this.body.parentElement, card = this.slot.querySelector<HTMLElement>(".agent-ask");
    if (s && this.ready && !this.state!.items.length) { s.scrollTop = 0; return; }
    if (this.stuck && s && (this.state?.items.length || card)) {
      s.scrollTop = s.scrollHeight;
      // A decision card longer than the panel shows its head first.
      const over = card ? card.getBoundingClientRect().top - s.getBoundingClientRect().top : 0;
      if (over < 0) s.scrollTop += over - 8;
      this.left = s.scrollTop;
    }
  }

  private fit(): void {
    this.input.style.height = "auto";
    this.input.style.height = `${Math.min(160, this.input.scrollHeight)}px`;
    this.button.disabled = !this.state?.running && !this.input.value.trim();
  }

  private place: Go = (sheet, range) => {
    const name = this.host.sheet(sheet);
    return name === undefined ? null : el("button", { class: "chat-at", type: "button", title: "Select these cells", onclick: () => this.host.go(name, range) }, `${name}!${range}`);
  };

  /** What to show around the conversation, and the state of the box. */
  draw(): void {
    const s = this.state, running = !!s?.running;
    this.foot.hidden = !this.ready;
    this.lines.hidden = !this.ready;
    this.lines.setAttribute("aria-busy", String(running));
    this.button.replaceChildren(...(running ? [el("span", { class: "stop-square", "aria-hidden": "true" }), "Stop"] : ["Send"]));
    this.button.classList.toggle("btn-primary", !running);
    this.button.setAttribute("aria-label", running ? "Stop the assistant" : "Send");
    this.fit();
    // While it thinks, nothing arrives: a line says that it works.
    const last = s?.items[s.items.length - 1], idle = running && !(last?.kind === "answer") && !(last?.kind === "step" && last.state === "running");
    this.lines.querySelector(".chat-wait")?.remove();
    this.drawSum(running);
    this.sentTo.textContent = `Sends to ${providerName(s?.key?.provider)} with your key.`;
    this.sentAll.textContent = whatIsSent(providerName(s?.key?.provider));
    // A change left from an earlier chat comes before the examples.
    const old = !!s && this.ready && !s.items.length;
    if (old !== (this.body.firstChild === this.slot)) { if (old) this.body.prepend(this.slot); else this.body.append(this.slot); }
    if (idle) this.lines.append(el("p", { class: "chat-wait" }, el("span", { class: "agent-dot", "data-state": "on", "aria-hidden": "true" }), "Thinking"));
    const shown = JSON.stringify([s?.off, !!s?.key, !!s?.items.length, s?.writes, this.host.owner(), this.host.examples(!!s?.writes)]);
    if (this.intro.dataset.shown === shown) return;
    this.intro.dataset.shown = shown;
    this.intro.replaceChildren(...this.start());
    this.intro.hidden = !this.intro.childElementCount;
  }

  private start(): HTMLElement[] {
    const s = this.state, who = providerName(s?.key?.provider);
    if (!s || (this.ready && s.items.length)) return [];
    const button = (label: string, run: (b: HTMLButtonElement) => void) => { const b: HTMLButtonElement = el("button", { class: "btn btn-small btn-primary", type: "button", onclick: () => run(b) }, label); return b; };
    if (s.off) return [
      el("h3", {}, "The assistant is off in this workbook"),
      el("p", {}, this.host.owner() ? `Each person uses their own ${who} key. ${who} then receives their messages, their selection, the names and types in this workbook, and the cells the assistant reads for them.` : "An owner of this space can turn it on."),
      ...(this.host.owner() ? [el("div", {}, button("Turn on", (b) => void this.turn(true, b)))] : [])];
    if (!s.key) return [
      el("h3", {}, "Ask about this workbook"),
      el("p", {}, s.writes ? "The assistant answers questions and makes changes you can undo. Deletions and large overwrites wait for you." : "The assistant answers questions about this workbook. You can view it, so the assistant changes nothing."),
      el("p", {}, `It runs on your own ${who} API key.`),
      el("div", {}, button("Add your key…", () => this.host.settings())),
      el("p", { class: "agent-quiet" }, whatIsSent(who))];
    return [
      el("h3", {}, "Send one of these"),
      el("ul", { class: "chat-examples" }, ...this.host.examples(s.writes).map((q) => el("li", {}, el("button", { type: "button", onclick: () => void this.send(q) }, q)))),
      el("p", { class: "agent-quiet" }, whatIsSent(who))];
  }

  private put(i: AssistantItem): void {
    const node = this.line(i), old = this.nodes.get(i.id);
    if (i.kind === "step") node.dataset.shown = this.recordOf(i);
    const had = old?.contains(document.activeElement);
    if (old) old.replaceWith(node);
    else { const wait = this.lines.querySelector(".chat-wait"); if (wait) wait.before(node); else this.lines.append(node); }
    this.nodes.set(i.id, node);
    // The control that was pressed is gone: the focus stays with its step.
    if (had) (node.querySelector<HTMLElement>("button") ?? this.input).focus({ preventScroll: true });
  }

  private line(i: AssistantItem): HTMLElement {
    switch (i.kind) {
      case "person": return el("div", { class: "chat-person" }, el("span", { class: "sr-only" }, "You: "), i.text);
      case "answer": return el("div", { class: "chat-answer" }, el("span", { class: "sr-only" }, "Assistant: "), ...answer(i.text, this.place));
      case "notice": {
        const key = i.problem && KEY_REFUSED.test(i.text), line = el("p", { class: `chat-notice${i.problem ? " problem" : ""}` }, i.problem ? icon("warning", 14) : null, el("span", {}, this.noticeText(i)));
        return key ? el("div", { class: "chat-next" }, line, el("button", { class: "btn btn-small", type: "button", onclick: () => this.host.settings() }, "Replace key…")) : line;
      }
      case "step": return this.step(i);
    }
  }

  /** The steps of the turn that `at` is in. */
  private turnOf(at: number): Extract<AssistantItem, { kind: "step" }>[] {
    const items = this.state?.items ?? [];
    let from = at, to = at + 1;
    while (from > 0 && items[from].kind !== "person") from--;
    while (to < items.length && items[to].kind !== "person") to++;
    return items.slice(from, to).filter((i) => i.kind === "step");
  }

  /** What the server says of a turn that ended early, with what stays after it. */
  private noticeText(i: Extract<AssistantItem, { kind: "notice" }>): string {
    const at = this.state?.items.findIndex((x) => x.id === i.id) ?? -1;
    if (i.problem && KEY_REFUSED.test(i.text)) return `${providerName(this.state?.key?.provider)} did not accept this key.`;
    if (i.text !== "Stopped." || at < 0) return i.text;
    return this.turnOf(at).some((x) => x.step !== undefined) ? "Stopped. Changes already made stay. Undo them in Changes." : "Stopped. Nothing was changed.";
  }

  /** After a turn: how many changes stand, and where they are reviewed and undone. */
  private drawSum(running: boolean): void {
    const items = this.state?.items ?? [];
    const made = running || !items.length ? 0 : new Set(this.turnOf(items.length - 1).filter((i) => i.step !== undefined && this.host.record(i.step)?.stands).map((i) => i.step)).size;
    if (!made) { this.sum.remove(); return; }
    const text = made === 1 ? "1 change applied." : `${made} changes applied.`;
    if (this.sum.dataset.shown !== text) {
      this.sum.dataset.shown = text;
      this.sum.replaceChildren(icon("check", 14), el("span", {}, `${text} Review or undo in `, el("button", { class: "agent-link", type: "button", onclick: () => this.host.changes() }, "Changes")));
    }
    if (this.lines.lastChild !== this.sum) this.lines.append(this.sum);
  }

  /** A step as a record. One that changed the workbook is the agent feed's own row; one that read
   *  is a line, with its cells as a link; one that waits or failed says so. */
  private step(i: Extract<AssistantItem, { kind: "step" }>): HTMLElement {
    const record = i.step === undefined ? undefined : this.host.record(i.step);
    if (record && i.state === "done") return el("div", { class: "chat-record" }, record.row());
    const over = i.state === "waiting" && !!i.changeset && this.decided.has(i.changeset), outcome = over ? this.host.outcome(i.changeset!) : undefined;
    const name = i.sheet && this.host.sheet(i.sheet), link = name && i.range && spansOf(i.range).length > 0 ? this.place(name, i.range) : null;
    const at = i.range ? `${i.sheet ? `${i.sheet}!` : ""}${i.range}` : "";
    const said = i.state === "running" ? doingWords(i.tool, i.sheet, i.range) : i.state === "failed" ? couldNot(i.tool, i.sheet, i.range)
      : `${didWords(i.tool, true).replace(/ a table$/, i.table ? ` ${i.table}` : " a table")}${at ? ` in ${at}` : i.sheet ? ` in ${i.sheet}` : i.table && !/table/.test(i.tool) ? ` in ${i.table}` : ""}`;
    const cut = link && at ? said.lastIndexOf(at) : -1;
    const mark = over ? icon("check", 14) : { running: el("span", { class: "agent-dot", "data-state": "on" }), done: icon("check", 14), waiting: icon("clock", 14), failed: icon("x", 14) }[i.state];
    mark.setAttribute("aria-hidden", "true");
    const query = i.sql ? el("pre", { tabindex: "0", hidden: true }, i.sql) : null;
    const show: HTMLButtonElement | null = query && el("button", { class: "agent-link chat-query", type: "button", "aria-expanded": "false", onclick: () => {
      query.hidden = !query.hidden;
      show!.setAttribute("aria-expanded", String(!query.hidden));
      show!.firstChild!.textContent = query.hidden ? "Show query" : "Hide query";
    } }, "Show query", icon("chevron", 12));
    return el("div", { class: "chat-step", "data-state": over ? "done" : i.state }, el("span", { class: "chat-mark" }, mark),
      el("div", {},
        el("p", {}, ...(cut >= 0 ? [said.slice(0, cut), link, said.slice(cut + at.length)] : [said]), show && " ", show),
        i.label && !said.includes(i.label) ? el("p", { class: "agent-quiet" }, i.label) : null,
        over ? el("p", { class: "chat-outcome" }, el("span", {}, outcome?.words ?? "Decided"), outcome?.undo) : i.state === "waiting" ? el("button", { class: "agent-link chat-asks", type: "button", onclick: () => this.host.waiting() }, "Waits for your decision") : null,
        i.problem ? el("p", { class: "agent-quiet" }, message({ message: plainWords(i.problem).replace(/^sheet ["“](.+?)["”] not found\.?$/i, "No sheet is called “$1”") })) : null,
        query));
  }
}
