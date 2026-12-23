// Where the Table under the cursor came from: a chip at the right of the formula bar and one
// popover under it (source, age, Refresh, Make an editable copy, Disconnect). Typing into a
// connected Table opens the same kind of popover at the cell, with the ways to get what the
// person wanted: a copy they can edit, or write-back. With write-back on, the chip counts what
// waits to be sent.

import { formatCount } from "../format";
import { icon, type IconName } from "../icons";
import type { LinkedTable, SheetTableInfo, SourceDrafts } from "../protocol";
import { ago, KIND_LABEL, placeOf, plainSourceError, READ_ONLY_KINDS, scheduleText, type Schedule } from "../sources";
import type { ServerEvent } from "../types";
import { closeMenu, el, markInvalid } from "../ui";
import { selectBox } from "./dropdown";
import { changeCount, unsentText } from "./sourcesend";

export interface SourceActions {
  /** The person can only look: no refresh, copy or disconnect. */
  viewer(): boolean;
  /** False when it failed; `quiet`: the popover says why, so nothing else does. */
  refresh(link: LinkedTable, quiet: boolean): Promise<boolean>;
  cancel(link: LinkedTable): Promise<void>;
  schedule(link: LinkedTable, s: Schedule): Promise<void>;
  writeBack(link: LinkedTable, on: boolean): void;
  review(link: LinkedTable): void;
  discard(link: LinkedTable): void;
  /** Owners turn write-back on and off. */
  owner(): boolean;
  /** A copy of every record; under a filter it asks first whether to copy only those shown. */
  copy(): void;
  disconnect(link: LinkedTable): void;
}

/** "Postgres", or the table's name at its source while the kind is not known. */
export function sourceName(info: SheetTableInfo, link?: LinkedTable): string {
  return link ? KIND_LABEL[link.link.kind] ?? link.link.kind : info.source.label || "its source";
}

/** The tables that "Sample data" makes. */
const SAMPLE = /^flights(_\d+)?$/;

let shut: ((refocus: boolean) => void) | null = null;

/** Show `box` below `at` (or above it when there is no room). One at a time; it closes on
 *  Escape and on a press elsewhere. */
function popover(box: HTMLElement, at: { left: number; right: number; top: number; bottom: number }, end: boolean, closed: (refocus: boolean) => void, o: { owner?: HTMLElement; moves?: boolean } = {}): void {
  closeMenu();
  shut?.(false);
  document.body.append(box);
  const b = box.getBoundingClientRect();
  box.style.left = `${Math.max(8, Math.min(end ? at.right - b.width : at.left, innerWidth - b.width - 8))}px`;
  box.style.top = `${at.bottom + 6 + b.height > innerHeight - 8 ? Math.max(8, at.top - 6 - b.height) : at.bottom + 6}px`;
  const abort = new AbortController(), { signal } = abort;
  const close = shut = (refocus) => {
    if (signal.aborted) return;
    abort.abort();
    box.remove();
    if (shut === close) shut = null;
    closed(refocus);
  };
  // A list opened from the popover belongs to it.
  document.addEventListener("pointerdown", (e) => { const at = e.target as Element; if (!box.contains(at) && !o.owner?.contains(at) && !at.closest?.(".menu")) close(false); }, { capture: true, signal });
  document.addEventListener("keydown", (e) => {
    if ((e.target as Element).closest?.(".menu")) return;
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(true); }
    // The cell under the popover changes: it no longer speaks of the right one.
    else if (o.moves && !box.contains(document.activeElement) && /^(Arrow|Tab|Enter|Page|Home|End)/.test(e.key)) close(false);
  }, { capture: true, signal });
  addEventListener("resize", () => close(false), { signal });
}

export class SourceChip {
  readonly el = el("div", { class: "source-chip", role: "group", "aria-label": "Source of this table", hidden: true });
  private info: SheetTableInfo | null = null;
  private link: LinkedTable | undefined;
  private drafts: SourceDrafts | undefined;
  /** Rows read so far by the refresh that runs now, by link. */
  private running = new Map<string, number>();
  private open: HTMLButtonElement | null = null;
  /** Keeps "3 min ago" true; ends with the page it belongs to. */
  private timer = window.setInterval(() => {
    if (!this.el.isConnected) { clearInterval(this.timer); shut?.(false); } else if (!shut) this.draw();
  }, 30_000);

  constructor(private act: SourceActions) {}

  private get refreshing(): boolean { return !!this.link && this.running.has(this.link.link.id); }

  /** A refresh of some connected Table started, read more rows or ended. */
  progress(e: Extract<ServerEvent, { event: "source_refresh" }>): void {
    if (e.phase === "started" || e.phase === "reading") this.running.set(e.link, e.rows ?? 0);
    else this.running.delete(e.link);
    if (e.link === this.link?.link.id) this.draw();
  }

  show(info: SheetTableInfo | null, link?: LinkedTable, drafts?: SourceDrafts): void {
    if (info?.name !== this.info?.name || info?.source.kind !== this.info?.source.kind) shut?.(false);
    this.info = info;
    this.link = link;
    this.drafts = drafts;
    this.draw();
  }

  private draw(): void {
    const { info, link } = this;
    const kind = info?.source.kind;
    this.el.hidden = !info || (kind !== "connected" && kind !== "file" && !SAMPLE.test(info.name));
    if (!info || this.el.hidden) { this.el.replaceChildren(); return; }
    const hadFocus = this.el.contains(document.activeElement) ? (document.activeElement as HTMLElement).className : "";
    const connected = kind === "connected";
    // Stopped or failed: red, with a sign of its own, until a refresh works again.
    const trouble = !connected || !link || this.refreshing ? "" : link.control.paused ? "Schedule paused" : link.control.last_error ? "Last refresh failed" : "";
    const facts = connected
      ? [...(link ? [placeOf(link.link)] : []), info.source.write_back ? "Write-back on" : "Read-only", trouble || (this.refreshing && link ? this.readText(link) : info.source.refreshed_at ? `Updated ${ago(info.source.refreshed_at)}` : ""),
        !trouble && link && !info.source.write_back && !(link.control.daily_at || link.control.refresh_minutes) ? "Refreshes when you ask" : ""]
      : ["Edits stay in this workbook"];
    this.open = this.face(trouble ? "warning" : connected ? info.source.write_back ? "pencil" : "lock" : "file", connected ? sourceName(info, link) : info.source.label || "Sample data", facts.filter(Boolean), trouble);
    const d = this.drafts;
    const review = connected && link && d?.rows ? el("button", { class: "source-chip-pending", type: "button", title: "Review and send", "aria-label": `Review and send: ${unsentText(d)}${d.conflicts ? `, ${formatCount(d.conflicts)} in conflict` : ""}`, onclick: () => { shut?.(false); this.act.review(link); } },
      el("span", { class: "chip-long" }, `Review and send (${formatCount(d.rows)})`), el("span", { class: "chip-short" }, `Send… ${formatCount(d.rows)}`),
      d.conflicts ? el("span", { class: "source-chip-conflict" }, el("span", { class: "chip-long" }, `${formatCount(d.conflicts)} in conflict`), el("span", { class: "chip-short" }, "!")) : null) : null;
    this.el.replaceChildren(this.open, ...(review ? [review] : []), ...(this.canRefresh() ? [this.refreshButton()] : []));
    if (hadFocus) [...this.el.querySelectorAll<HTMLElement>("button")].find((b) => b.className === hadFocus)?.focus();
  }

  private face(name: IconName, title: string, facts: string[], trouble: string): HTMLButtonElement {
    const text = [title, ...facts].join(" · "), calm = facts.filter((f) => f !== trouble);
    return el("button", { class: `source-chip-main${trouble ? " is-trouble" : ""}${this.link?.control.paused ? " is-paused" : ""}`, type: "button", title: text, "aria-label": text, "aria-haspopup": "dialog", "aria-expanded": "false", onclick: () => this.toggle() },
      icon(name, 14), el("strong", {}, title), el("span", {}, " · ", trouble ? el("b", {}, trouble) : null, `${trouble && calm.length ? " · " : ""}${calm.join(" · ")}`));
  }

  /** Refresh needs the connection the Table was read through. */
  private canRefresh(): boolean { return !!this.link?.connection_name && !this.act.viewer(); }

  private refreshButton(): HTMLButtonElement {
    const link = this.link, cls = "source-chip-refresh";
    if (this.refreshing && link) return el("button", { class: cls, type: "button", "aria-label": "Cancel the refresh", "aria-busy": "true", onclick: () => { shut?.(false); void this.act.cancel(link); } }, icon("refresh", 14), el("span", {}, "Cancel"));
    // A paused schedule starts again when it is set again, which the popover does.
    if (link?.control.paused) return el("button", { class: cls, type: "button", "aria-haspopup": "dialog", onclick: () => this.toggle(true) }, el("span", { class: "chip-keep" }, "Set schedule…"));
    const retry = !!link?.control.last_error;
    return el("button", { class: cls, type: "button", "aria-label": retry ? "Retry the refresh" : "Refresh", onclick: () => void this.refresh(false) },
      icon("refresh", 14), el("span", {}, retry ? "Retry" : "Refresh"));
  }

  /** `asked`: from the popover, which opens again to say why when it failed. */
  private async refresh(asked: boolean): Promise<void> {
    if (this.refreshing || !this.link) return;
    const link = this.link;
    shut?.(false);
    this.running.set(link.link.id, 0);
    this.draw();
    let done = true;
    try { done = await this.act.refresh(link, asked); } finally { this.running.delete(link.link.id); this.draw(); }
    if (!done && asked && !shut && this.link?.link.id === link.link.id) this.toggle();
  }

  private readText(link: LinkedTable): string {
    const n = this.running.get(link.link.id) ?? 0;
    return n ? `Refreshing, ${formatCount(n)} rows read` : "Refreshing…";
  }

  /** When the Table is refreshed by itself, as a choice in words, with its last and next run. */
  private scheduleRow(link: LinkedTable): HTMLElement {
    const c = link.control, now = c.daily_at ? "daily" : c.refresh_minutes ? String(c.refresh_minutes) : "";
    const zone = c.time_zone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
    const known: [string, string][] = [["", "Only when you ask"], ["15", "Every 15 minutes"], ["60", "Hourly"], ["360", "Every 6 hours"], ["daily", "Daily at"]];
    if (now && !known.some(([v]) => v === now)) known.splice(1, 0, [now, scheduleText(c)]);
    const time = el("input", { type: "text", inputmode: "numeric", maxlength: "5", placeholder: "09:00", autocomplete: "off", value: c.daily_at ?? "09:00", "aria-label": `Time of day, 00:00 to 23:59 (${zone.replace(/_/g, " ")})`, title: "00:00 to 23:59", hidden: now !== "daily" });
    const select = selectBox({ "aria-label": `Refresh ${link.link.table}` }, ...known.map(([value, label]) => el("option", { value, selected: value === now }, label)));
    const save = () => void this.act.schedule(link, select.value === "daily" ? { daily_at: time.value || "09:00", time_zone: zone } : select.value ? { every_minutes: Number(select.value) } : {}).then(() => { note.textContent = this.whenText(); });
    select.addEventListener("change", () => { time.hidden = select.value !== "daily"; save(); });
    time.addEventListener("input", () => markInvalid(time, false));
    time.addEventListener("change", () => {
      // "9", "9.30" and "0930" are times too.
      const m = /^(\d{1,2})(?:[:.]?(\d{2}))?$/.exec(time.value.trim()), ok = !!m && Number(m[1]) < 24 && Number(m[2] ?? 0) < 60;
      markInvalid(time, ok ? false : note);
      if (!ok) { note.textContent = "Write a time from 00:00 to 23:59."; return; }
      time.value = `${m[1].padStart(2, "0")}:${m[2] ?? "00"}`;
      save();
    });
    const again = c.paused && now ? el("button", { class: "btn btn-small", type: "button", onclick: save }, "Start again") : null;
    const note = el("p", { class: "source-when", "aria-live": "polite" }, this.whenText());
    return el("div", { class: "source-schedule" }, el("div", { class: "source-row" }, el("span", {}, "Refresh"), select, time), note, again);
  }

  private whenText(): string {
    const c = this.link?.control;
    if (!c || !(c.daily_at || c.refresh_minutes)) return "";
    const zone = (c.time_zone ?? Intl.DateTimeFormat().resolvedOptions().timeZone).replace(/_/g, " ");
    const at = (ms: number) => {
      const d = new Date(ms), day = (n: number) => { const x = new Date(); x.setDate(x.getDate() + n); return x.toDateString() === d.toDateString(); };
      const time = d.toLocaleTimeString([], { timeStyle: "short", ...(c.time_zone ? { timeZone: c.time_zone } : {}) });
      return `${day(0) ? "today" : day(1) ? "tomorrow" : day(-1) ? "yesterday" : d.toLocaleDateString([], { dateStyle: "medium" })}, ${time}`;
    };
    const last = c.last_run_at ?? c.last_refresh_at;
    return [c.next_refresh_at && !c.paused ? `Next run ${at(c.next_refresh_at)} (${zone}).` : "", last ? `Last run ${at(last)}.` : "", "Runs only while Alephgrid is open."].filter(Boolean).join(" ");
  }

  private toggle(schedule = false): void {
    const { info, link, open } = this;
    if (!info || !open) return;
    if (open.getAttribute("aria-expanded") === "true") { shut?.(true); return; }
    const editor = !this.act.viewer();
    const line = (text: string, cls = "") => el("p", { class: cls }, text);
    const age = info.source.refreshed_at ? new Date(info.source.refreshed_at) : null;
    const rows: HTMLElement[] = [];
    let main: HTMLElement | null = null;
    const item = (label: string, run: () => void) => el("button", { class: "menu-item", type: "button", onclick: () => { shut?.(false); run(); } }, label);
    const parts: (HTMLElement | null)[] = [];
    if (info.source.kind === "connected") {
      parts.push(el("h3", {}, icon(info.source.write_back ? "pencil" : "lock"), sourceName(info, link)));
      if (link) {
        parts.push(el("p", { class: "source-where" }, placeOf(link.link)),
          line([link.connection_name ? `Connection: ${link.connection_name}` : "", `${formatCount(link.link.source_rows)} rows at the source`].filter(Boolean).join(" · ")));
      }
      const why = link?.control.last_error;
      if (link && why) {
        const at = age?.toLocaleString([], { ...(age.toDateString() === new Date().toDateString() ? {} : { dateStyle: "medium" as const }), timeStyle: "short" });
        parts.push(el("div", { class: "source-problem", role: "alert" }, icon("warning"), el("p", {}, `${link.control.paused ? "The schedule is paused." : "Could not refresh."} ${sentence(plainSourceError(why, sourceName(info, link)))}${at ? ` Showing the data from ${at}.` : ""}`)));
      } else if (age) parts.push(line(`Updated ${ago(age.getTime())}, ${age.toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}.`));
      if (link && !link.connection_name) parts.push(line("Its connection was removed, so it cannot be refreshed."));
      if (editor) {
        if (link && this.canRefresh()) parts.push(this.scheduleRow(link));
        const can = !!link && this.act.owner() && !!link.connection_name;
        if (link && info.source.write_back) {
          const d = this.drafts;
          if (d?.rows) {
            parts.push(line(`${unsentText(d)}${d.conflicts ? `, ${formatCount(d.conflicts)} in conflict` : ""}.`, "source-unsent"));
            main = el("button", { class: "btn btn-small btn-primary", type: "button", onclick: () => { shut?.(false); this.act.review(link); } }, "Review and send");
            rows.push(item(`Discard ${changeCount(d)}…`, () => this.act.discard(link)));
          } else parts.push(line("Write-back is on. What you change waits here until you press Review and send, then Send."));
        } else parts.push(line(copyText(info, can && writable(link!), sourceName(info, link))));
        if (this.canRefresh()) rows.push(this.refreshing ? item("Cancel the refresh", () => void this.act.cancel(link!)) : item("Refresh now", () => void this.refresh(true)));
        if (info.source.write_back) rows.push(item("Make an editable copy", () => this.act.copy()));
        else main = this.copyButton("btn btn-small btn-primary");
        if (can && (info.source.write_back || writable(link))) rows.push(item(info.source.write_back ? "Turn off write-back…" : "Turn on write-back…", () => this.act.writeBack(link, !info.source.write_back)));
        if (link) rows.push(item("Disconnect…", () => this.act.disconnect(link)));
      } else parts.push(line("You can only view this workbook."));
    } else {
      parts.push(el("h3", {}, icon("file"), info.source.label || "Sample data"),
        line(`${age ? `Added ${ago(age.getTime())} · ` : ""}${formatCount(info.total_rows)} rows, ${formatCount(info.columns.length)} columns.`),
        line(info.source.label ? "The file is not changed. Edits, sorts and added columns stay in this workbook." : "Made-up flights, generated on this computer. Change anything you like."));
    }
    const box = el("div", { class: "source-popover", role: "dialog", "aria-label": "Source of this table", tabindex: "-1" }, ...parts,
      main ? el("div", { class: "source-actions" }, main) : null, rows.length ? el("div", { class: "source-menu" }, ...rows) : null);
    popover(box, this.el.getBoundingClientRect(), true, (refocus) => {
      this.open?.setAttribute("aria-expanded", "false");
      if (refocus) this.open?.focus();
    }, { owner: open });
    open.setAttribute("aria-expanded", "true");
    ((schedule && box.querySelector<HTMLElement>(".source-schedule .select")) || box.querySelector<HTMLElement>("button") || box).focus({ preventScroll: true });
    // Tabbing out of the popover closes it.
    box.addEventListener("focusout", (e) => { const to = e.relatedTarget as Node | null; if (to && !box.contains(to) && to !== open && !(to as Element).closest?.(".menu")) shut?.(false); });
  }

  private copyButton(cls: string): HTMLButtonElement {
    return el("button", { class: cls, type: "button", onclick: () => { shut?.(false); this.act.copy(); } }, icon("copy", 14), "Make an editable copy");
  }

  /** Someone typed into a connected Table: say so once, at the cell, and offer the copy. The
   *  grid keeps the keyboard, so what is typed next does not press the button. */
  explain(info: SheetTableInfo, link: LinkedTable | undefined, cell: { left: number; right: number; top: number; bottom: number }, done: () => void): void {
    const id = `${info.name}@${Math.round(cell.left)},${Math.round(cell.top)}`;
    if (document.querySelector<HTMLElement>(".source-popover")?.dataset.at === id) return;
    const back = !!link && this.act.owner() && !!link.connection_name && writable(link);
    const box = el("div", { class: "source-popover source-explain", role: "status", "data-at": id },
      el("button", { class: "icon-btn", type: "button", "aria-label": "Close", onclick: () => shut?.(true) }, icon("x")),
      el("h3", {}, icon("lock"), `This table is connected to ${sourceName(info, link)} and is read-only.`),
      el("p", {}, copyText(info, back, sourceName(info, link))),
      el("div", { class: "source-actions" }, this.copyButton("btn btn-small btn-primary"),
        back && link ? el("button", { class: "btn btn-small", type: "button", onclick: () => { shut?.(false); this.act.writeBack(link, true); } }, "Turn on write-back…") : null));
    popover(box, cell, false, (refocus) => { if (refocus) done(); }, { moves: true });
  }
}

/** Rows can be told apart at the source, and the kind of source takes changes. */
export const writable = (t: LinkedTable): boolean => !t.link.view && !t.link.query && t.link.columns.some((c) => c.key) && !READ_ONLY_KINDS.has(t.link.kind);

/** A reason as a sentence of its own. */
const sentence = (text: string): string => `${text[0]?.toUpperCase() ?? ""}${text.slice(1)}${/[.!?]$/.test(text) ? "" : "."}`;

/** The ways to change what is read-only. `back`: changes can be sent to `source`. */
function copyText(info: SheetTableInfo, back: boolean, source: string): string {
  const copy = info.view.filters.length
    ? `Make an editable copy of all ${formatCount(info.total_rows)} rows, or only the ${formatCount(info.row_count)} shown`
    : "Make an editable copy";
  return back ? `${copy} to change values in this workbook only. Or turn on write-back to edit this table and send your changes to ${source}.` : `${copy} to change values in this workbook only.`;
}
