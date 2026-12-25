// S.11: the comments pane of a sheet: threads by cell with author and time, reply, resolve,
// reopen and delete. Changes by others arrive as sheet events and the pane reloads.

import type { Rpc } from "./api";
import { clearError, el, showMenu, toastError } from "./ui";
import { commentText, loadPeople, mentionField, personName } from "./mentions";
import { icon } from "./icons";
import { columnLetter, shortStamp } from "./format";
import type { CellComment, Person } from "./protocol";

export interface CommentsHost {
  sheet(): number | null;
  go(row: number, column: number): void;
  pane(panel: HTMLElement): { close: () => void };
  changed(list: CellComment[]): void;
  canEdit(): boolean;
  /** Whether this person may add comments. */
  canComment(): boolean;
}

const when = (ms: number) => shortStamp(ms);

export class CommentsPane {
  private list = el("div", { class: "comments-list" });
  private panel: HTMLElement;
  private handle: { close: () => void };
  closed = false;
  private people: Promise<Person[]>;

  constructor(private rpc: Rpc, private host: CommentsHost) {
    const close = el("button", { class: "icon-btn", type: "button", "aria-label": "Close comments" }, icon("x"));
    close.addEventListener("click", () => this.close());
    // Errors of the pane's actions show in it, not only in a toast (U.11a).
    this.panel = el("aside", { class: "comments-pane analyze-pane", "aria-label": "Comments", "data-errors": true },
      el("header", { class: "analyze-head" }, el("h2", {}, "Comments"), close), this.list);
    this.panel.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.preventDefault(); this.close(); } });
    this.handle = host.pane(this.panel);
    this.people = loadPeople(rpc);
    void this.reload();
  }

  async reload(): Promise<void> {
    const sheet = this.host.sheet();
    if (sheet === null || this.closed) return;
    let all: CellComment[];
    const people = await this.people;
    try { all = await this.rpc.call("comments", { sheet }); } catch (e) { toastError(e, this.panel); return; }
    // Another sheet is open now, and asks for its own.
    if (this.host.sheet() !== sheet) return;
    this.host.changed(all);
    const threads = all.filter((c) => !c.parent);
    if (!threads.length) { this.list.replaceChildren(el("p", { class: "analyze-hint" }, this.host.canComment() ? "No comments on this sheet. Right-click a cell and choose Add comment." : "No comments on this sheet.")); return; }
    this.list.replaceChildren(...threads.map((t) => {
      const replies = all.filter((c) => c.parent === t.id);
      const item = (c: CellComment) => el("div", { class: "comment" },
        el("div", { class: "comment-meta" }, el("strong", {}, personName(c.author, people)), el("span", { class: "muted" }, ` · ${when(c.created_ms)}${c.edited_ms ? " · edited" : ""}`)),
        el("p", { class: "comment-text" }, ...commentText(c.text, c.mentions ?? [], people)));
      const ref = `${columnLetter(t.column)}${t.row + 1}`;
      const reply = el("input", { type: "text", placeholder: "Reply", "aria-label": `Reply to the comment on ${ref}` }) as HTMLInputElement;
      const named = mentionField(reply, people);
      const send = el("button", { class: "btn btn-small", type: "button", disabled: true, onclick: () => answer() }, "Reply");
      reply.addEventListener("input", () => { send.disabled = !reply.value.trim(); });
      const answer = () => { if (reply.value.trim()) void this.act(() => this.rpc.call("add_comment", { sheet: this.host.sheet()!, row: t.row, column: t.column, text: reply.value, parent: t.id, mentions: named.ids() })); };
      reply.addEventListener("keydown", (e) => { if (e.key === "Enter") answer(); });
      const btn = (label: string, run: () => Promise<unknown>) => { const b = el("button", { class: "btn btn-ghost btn-small", type: "button" }, label); b.addEventListener("click", () => void this.act(run)); return b; };
      const go = el("button", { class: "comment-cell", type: "button", "aria-label": `Go to ${ref}` }, ref);
      go.addEventListener("click", () => this.host.go(t.row, t.column));
      return el("section", { class: `comment-thread${t.resolved ? " resolved" : ""}`, "aria-label": `Comment on ${ref}` },
        el("div", { class: "comment-head" }, go, t.resolved ? el("span", { class: "badge" }, "Resolved") : null,
          t.assignee ? el("span", { class: "comment-meta comment-assigned" }, `Assigned to ${t.assignee === people.find((p) => p.me)?.id ? "you" : personName(t.assignee, people)}`) : null),
        item(t), ...replies.map(item), this.host.canComment() ? el("div", { class: "comment-reply" }, reply, send) : null,
        // Who only reads the workbook reads its comments too.
        !this.host.canEdit() ? null : el("div", { class: "comment-actions" },
          btn(t.resolved ? "Reopen" : "Resolve", () => this.rpc.call("resolve_comment", { sheet: this.host.sheet()!, comment: t.id, resolved: !t.resolved })),
          people.length ? this.assign(t, people) : null,
          btn("Delete", () => this.rpc.call("delete_comment", { sheet: this.host.sheet()!, comment: t.id }))));
    }));
  }

  /** Choose who a thread is for. */
  private assign(t: CellComment, people: Person[]): HTMLElement {
    const to = (id: string | null) => void this.act(() => this.rpc.call("assign_comment", { sheet: this.host.sheet()!, comment: t.id, ...(id ? { to: id } : {}) }));
    const b: HTMLButtonElement = el("button", { class: "btn btn-ghost btn-small", type: "button", "aria-haspopup": "menu", onclick: () => {
      const r = b.getBoundingClientRect();
      showMenu([...people.map((p) => ({ label: p.me ? `${p.name} (you)` : p.name, checked: t.assignee === p.id, action: () => to(p.id) })), "sep" as const, { label: "Nobody", checked: !t.assignee, action: () => to(null) }], r.left, r.bottom + 4, { label: "Assign to", above: r.top - 4 });
    } }, "Assign");
    return b;
  }

  private async act(run: () => Promise<unknown>): Promise<void> {
    clearError(this.panel);
    try { await run(); await this.reload(); } catch (e) { toastError(e, this.panel); }
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.handle.close();
  }
}
