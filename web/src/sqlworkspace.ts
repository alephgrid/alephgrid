// The SQL workspace: a schema browser, an editor with completion and `$name` parameters,
// bounded result previews labelled with the tables and revision they read (stale once one
// of those tables changes), a run history kept in this browser, exports of the complete
// result, saved and live queries, and the ways a result becomes a table or a sheet. SQL
// reads whole tables; when the grid shows a filtered view, the workspace says so and offers
// that view's rows as SQL (built by the server) only on request. Everything here is a
// convenience; the server checks every statement and parameter itself.

import { api, Rpc, RpcError, type CallOptions } from "./api";
import type { DockHandle } from "./dock";
import { formatCount, formatValue, isNumericKind, shortStamp } from "./format";
import type {
  ParamType, QueryKind, QueryParam, QueryResult, SavedQuery, SheetCopy, TableSchema, ViewSpec,
} from "./protocol";
import { completionAt, findParams, isInternal, mentionedNames, quoteIdent, type Completion } from "./sqltext";
import type { ServerEvent } from "./types";
import { choiceDialog, confirmDialog, edges, el, formDialog, openModal, pointerDrag, showMenu, toast, toastError, wrong } from "./ui";
import { selectBox } from "./shell/dropdown";
import { assistantSettings, whatSqlSends } from "./shell/assistantsettings";
import { providerName } from "./shell/chat";
import { draftKeyOf, historyKeyOf } from "./sqlkept";

/** Rows a preview asks for; the server never returns more than 5,000. */
const PREVIEW_ROWS = 500;
/** Most suggestions shown at once. */
const MAX_SUGGESTIONS = 20;
/** Runs kept in the history (per workbook, in this browser). */
const HISTORY_MAX = 50;
/** The editor's height in pixels: limits, keyboard step, default; remembered in this browser. */
const EDITOR_KEY = "alephgrid-sql-editor";
const EDITOR_MIN = 56, EDITOR_MAX = 480, EDITOR_STEP = 16, EDITOR_DEFAULT = 104;

const PARAM_TYPES: { value: ParamType; label: string; placeholder: string }[] = [
  { value: "text", label: "Text", placeholder: "text" },
  { value: "integer", label: "Integer", placeholder: "e.g. 42" },
  { value: "decimal", label: "Decimal", placeholder: "e.g. 12.50" },
  { value: "double", label: "Double", placeholder: "e.g. 3.14" },
  { value: "boolean", label: "True / false", placeholder: "true or false" },
  { value: "date", label: "Date", placeholder: "YYYY-MM-DD" },
  { value: "timestamp", label: "Date & time", placeholder: "YYYY-MM-DD HH:MM:SS" },
];

const KIND_LABEL: Record<QueryKind, string> = { query: "Saved query", live: "Live query" };

/** What the workspace needs from the workbook screen. */
export interface SqlHost {
  rpc: Rpc;
  workbookId: string;
  /** The signed-in person's id; empty where there are no accounts. */
  user: string;
  /** Rows a sheet copy holds at most (from /api/config). */
  sheetCopyRows: number;
  /** Text for an empty editor (no draft kept in this browser). */
  sampleSql: string;
  /** A table was created: show it. */
  openTable(name: string): Promise<void>;
  /** A sheet was created: show it and say what was copied. */
  openSheet(copy: SheetCopy): Promise<void>;
  /** Start a browser download of `href` (streamed to disk, not into memory). */
  download(href: string): void;
  /** The workspace was closed. */
  closed(): void;
  /** Show the workspace docked beside the grid instead of as a modal dialog (U.05). The host
   *  calls `onClose` when the person closes the dock; `close` removes it. */
  dock?(panel: HTMLElement, onClose: () => void): DockHandle;
  /** The grid's current table view when it is not the whole table (filters, sort or hidden
   *  columns), so the workspace can say that SQL does not see them. */
  gridView?(): GridView | null;
}

/** A filtered, sorted or narrowed table view in the grid: `rows` it shows of `total`. */
export interface GridView { spec: ViewSpec; rows: number; total: number | null }

type ParamState = { type: ParamType; value: string; isNull: boolean };
type Draft = { sql: string; params: ({ name: string } & ParamState)[]; saved?: string };
/** The saved query (and version) loaded into the editor. */
type Loaded = { id: string; name: string; kind: QueryKind; version: number; latest: number; sql: string; params: QueryParam[] };
/** The request the workspace is waiting for. */
type Job = { seq: number; id: number; label: string; kind: "query" | "other"; cancelling?: boolean };
type Shown = { sql: string; params: QueryParam[]; result: QueryResult; live: boolean };
/** One run in the history: what ran and how it ended. */
type Run = {
  sql: string; params: QueryParam[]; at: number;
  outcome: "rows" | "error" | "cancelled" | "change";
  rows?: number; truncated?: boolean; revision?: number; message?: string;
};
type Suggestion = { label: string; insert: string; detail: string };

let workspaceSeq = 0;

function plural(n: number, one: string, many = `${one}s`): string {
  return `${formatCount(n)} ${n === 1 ? one : many}`;
}

function sameParams(a: QueryParam[], b: QueryParam[]): boolean {
  const norm = (p: QueryParam[]) => JSON.stringify(p.map((x) => [x.name, x.type, x.value ?? null]));
  return norm(a) === norm(b);
}

function clock(at: number): string {
  return new Date(at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

/** "a", "a and b", "a, b and c". */
function joinAnd(parts: string[]): string {
  return parts.length < 2 ? parts.join("") : `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}`;
}

function firstLine(text: string): string {
  const line = text.split("\n", 1)[0];
  return line.length > 160 ? `${line.slice(0, 160)}…` : line;
}

function codeOf(e: unknown): string | undefined {
  return e instanceof RpcError ? e.code : undefined;
}

/** Position of `pos` inside a textarea, relative to its padding box (a hidden mirror element). */
function caretCoords(ta: HTMLTextAreaElement, pos: number): { left: number; top: number; height: number } {
  const cs = getComputedStyle(ta);
  const mirror = document.createElement("div");
  for (const p of ["boxSizing", "width", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft", "borderTopWidth",
    "borderRightWidth", "borderBottomWidth", "borderLeftWidth", "fontFamily", "fontSize", "fontWeight", "lineHeight",
    "letterSpacing", "tabSize"] as const) {
    mirror.style[p] = cs[p];
  }
  Object.assign(mirror.style, { position: "absolute", visibility: "hidden", top: "0", left: "-9999px", whiteSpace: "pre-wrap", overflowWrap: "break-word" });
  mirror.textContent = ta.value.slice(0, pos);
  const mark = document.createElement("span");
  mark.textContent = ta.value.slice(pos, pos + 1) || ".";
  mirror.append(mark);
  document.body.append(mirror);
  const height = parseFloat(cs.lineHeight) || parseFloat(cs.fontSize) * 1.4;
  const out = { left: mark.offsetLeft - ta.scrollLeft, top: mark.offsetTop - ta.scrollTop, height };
  mirror.remove();
  return out;
}

export class SqlWorkspace {
  private rpc: Rpc;
  private uid = `sqlws${++workspaceSeq}`;
  private modal: { close: () => void; expand?: () => void } | null = null;
  private disposed = false;
  private timers = new Set<number>();

  private schema: TableSchema[] = [];
  private saved: SavedQuery[] = [];
  private loaded: Loaded | null = null;
  private paramState = new Map<string, ParamState>();
  private paramNames: string[] = [];
  private job: Job | null = null;
  /** Bumped by every request; a reply whose number is no longer current is ignored. */
  private runSeq = 0;
  private shown: Shown | null = null;
  /** When the shown result was read, and which of its source tables changed since. */
  private readAt = 0;
  private staleSources = new Set<string>();
  /** The grid's filtered view the scope note describes. */
  private gridView: GridView | null = null;
  private resultTab = 0;
  private editorHeight = EDITOR_DEFAULT;
  private resultTabs: HTMLButtonElement[] = [];
  private resultPanels: HTMLElement[] = [];
  /** Expanded tables in the schema tree, and the item that has the tree's tab stop. */
  private expanded = new Set<string>();
  private treeFocus = "";
  private suggestions: Suggestion[] = [];
  private completion: Completion | null = null;
  private activeSuggestion = 0;

  private editor = el("textarea", {
    class: "sql-editor mono", spellcheck: "false", rows: 8, role: "combobox", "aria-label": "SQL query",
    "aria-autocomplete": "list", "aria-expanded": "false",
  });
  private listbox = el("ul", { class: "sql-suggest", role: "listbox", "aria-label": "Suggestions", hidden: true });
  private tree = el("ul", { class: "sql-tree", role: "tree", "aria-label": "Tables and columns" });
  private savedList = el("ul", { class: "sql-saved-list", "aria-label": "Saved queries" });
  private loadedEl = el("div", { class: "sql-loaded muted" });
  private paramsEl = el("div", { class: "sql-params", role: "group", "aria-label": "Parameters", hidden: true });
  private paramError = el("div", { class: "dialog-error sql-param-error", role: "alert" });
  private status = el("span", { class: "muted sql-status", role: "status" });
  private cancelBtn = el("button", { class: "btn sql-cancel", hidden: true, onclick: () => this.cancel() }, "Cancel");
  private freshEl = el("div", { class: "sql-fresh", hidden: true });
  private scopeEl = el("div", { class: "sql-scope", hidden: true });
  private editorGrip = el("div", {
    class: "sql-editor-grip", role: "separator", tabindex: 0, "aria-orientation": "horizontal", "aria-label": "Resize SQL editor",
    "aria-valuemin": String(EDITOR_MIN), "aria-valuemax": String(EDITOR_MAX), title: "Drag, or use the arrow keys, to resize",
  });
  private historyList = el("ul", { class: "sql-history-list", role: "list", "aria-label": "Query history" });
  private historyEmpty = el("p", { class: "muted sql-history-empty" }, "No runs yet. Each run is kept here, in this browser only.");
  private clearHistoryBtn = el("button", { class: "btn btn-small", type: "button", onclick: () => this.clearHistory() }, "Clear history");
  private noticeEl = el("div", { class: "sql-notice", hidden: true });
  private results = el("div", { class: "sql-results", tabindex: 0, role: "region", "aria-label": "Query results" });

  /** "Ask": a question that the person's AI provider turns into a query. It is shown, never run. */
  private askEl = el("form", { class: "sql-ask", hidden: true, "aria-label": "Ask for a query", onsubmit: (e: Event) => { e.preventDefault(); void this.ask(); } });
  private askInput = el("input", { type: "text", placeholder: "Ask in your own words, for example: total sales per month", "aria-label": "What the query should answer", maxlength: "2000", autocomplete: "off", "aria-describedby": `${this.uid}-ask` });
  private askButton = el("button", { class: "btn", type: "submit" }, "Write SQL");
  private askSaid = el("p", { id: `${this.uid}-ask`, class: "sql-ask-said", role: "status" });
  private askKey: string | null = null;
  private askSeq = 0;

  constructor(private host: SqlHost) {
    this.rpc = host.rpc;
    this.askEl.append(this.askInput, this.askButton, this.askSaid);
  }

  private get draftKey(): string {
    return draftKeyOf(this.host.workbookId, this.host.user);
  }

  // ---------------------------------------------------------------- opening

  open(): void {
    const listId = `${this.uid}-list`;
    this.listbox.id = listId;
    this.editor.setAttribute("aria-controls", listId);
    this.restoreDraft();
    this.editor.addEventListener("keydown", (e) => this.editorKey(e));
    this.editor.addEventListener("input", () => {
      this.syncParams();
      this.saveDraft();
      this.updateLoaded();
      this.complete(false);
    });
    this.editor.addEventListener("blur", () => this.hideSuggestions());
    this.editor.addEventListener("click", () => this.hideSuggestions());
    this.tree.addEventListener("keydown", (e) => this.treeKey(e));
    this.results.replaceChildren(el("p", { class: "muted" }, "Run a query to preview its first rows. Export writes every row to a file."));
    this.setupEditorGrip();
    this.setupResultTabs();
    const docked = !!this.host.dock;
    const dialog = el("div", { class: docked ? "sql-workspace sql-docked" : "dialog dialog-wide sql-workspace" },
      el("div", { class: "sql-head" },
        el("h2", {}, "SQL"),
        el("p", { class: "sql-hint" },
          "Reads this workbook’s tables.", el("span", {}, " Use $name for parameters.")),
      ),
      el("div", { class: "sql-body" },
        el("aside", { class: "sql-side" },
          el("section", { "aria-labelledby": `${this.uid}-tables` },
            el("h3", { id: `${this.uid}-tables` }, "Tables"),
            this.tree,
            el("small", { class: "muted" }, "Enter or click inserts a name at the cursor."),
          ),
          el("section", { "aria-labelledby": `${this.uid}-saved` },
            el("h3", { id: `${this.uid}-saved` }, "Saved queries"),
            this.savedList,
          ),
        ),
        el("div", { class: "sql-main" },
          this.scopeEl,
          this.askEl,
          this.loadedEl,
          el("div", { class: "sql-editor-wrap" }, this.editor, this.listbox),
          this.editorGrip,
          this.paramsEl,
          this.paramError,
          edges(el("div", { class: "dialog-actions sql-actions" },
            el("button", { class: "btn btn-primary", onclick: () => this.run(), title: "⌘/Ctrl + Enter" }, "Run"),
            this.cancelBtn,
            this.status,
            el("div", { class: "spacer" }),
            el("button", { class: "btn", onclick: () => this.saveQuery(false) }, "Save query"),
            el("button", { class: "btn", onclick: () => this.saveQuery(true) }, "Save as…"),
            el("button", { class: "btn", onclick: () => this.exportResult() }, "Export…"),
            el("button", { class: "btn", onclick: () => this.toSheet(), title: `Up to ${formatCount(this.host.sheetCopyRows)} rows` }, "Open in sheet"),
            el("button", { class: "btn", onclick: () => this.toTable() }, "Save as table"),
            docked ? null : el("button", { class: "btn", onclick: () => this.close() }, "Close"),
          )),
          el("div", { class: "sql-tabs", role: "tablist", "aria-label": "Results and history" }, ...this.resultTabs),
          ...this.resultPanels,
        ),
      ),
    );
    this.modal = this.host.dock ? this.host.dock(dialog, () => this.close()) : openModal(dialog, () => this.close());
    this.roomForEditor();
    this.syncParams();
    this.updateLoaded();
    this.renderScope();
    this.renderHistory();
    this.editor.focus();
    this.loadSchema();
    this.loadSaved();
    void this.loadAsk();
  }

  // -------------------------------------------------------------------- ask

  /** Whether a question can be asked here, and with whose key. */
  private async loadAsk(): Promise<void> {
    const s = await this.rpc.call("assistant_state").catch(() => null);
    if (this.disposed) return;
    this.askEl.hidden = !s || !!s.off;
    this.askKey = s?.key ? s.key.provider : null;
    this.askInput.hidden = !this.askKey;
    this.askButton.type = this.askKey ? "submit" : "button";
    this.askButton.textContent = this.askKey ? "Write SQL" : "Add your key…";
    this.askButton.onclick = this.askKey ? null : () => void assistantSettings(() => void this.loadAsk());
    this.askEl.toggleAttribute("data-setup", !this.askKey);
    this.askSaid.replaceChildren(this.askKey ? whatSqlSends(providerName(this.askKey)) : "Ask in your own words and get a query to check. Nothing runs until you press Run. It needs your own AI provider key.");
  }

  private async ask(): Promise<void> {
    if (this.askSeq) { void this.rpc.cancel(this.askSeq).catch(() => {}); return; }
    const question = this.askInput.value.trim();
    if (!question) { this.askInput.focus(); return; }
    this.askButton.textContent = "Cancel";
    this.askInput.readOnly = true;
    this.askSaid.classList.remove("problem");
    this.askSaid.replaceChildren("Writing the query…");
    const say = (text: string, problem = false, ...more: HTMLElement[]) => { this.askSaid.classList.toggle("problem", problem); this.askSaid.replaceChildren(text, ...more); };
    try {
      const out = await this.rpc.request("assistant_sql", { question }, { onSent: (id) => { this.askSeq = id; } });
      if (this.disposed) return;
      if (!out.sql) { say(out.note ?? "There is no query for this question.", true); return; }
      const before = this.editor.value;
      const put = (sql: string) => { this.replaceEditor(sql); this.saveDraft(); this.updateLoaded(); this.hideSuggestions(); };
      put(out.sql);
      this.setEditorHeight(Math.max(this.editorHeight, Math.min(260, this.editor.scrollHeight + 2)), false);
      const back = before.trim() && before !== out.sql ? [" ", el("button", { class: "agent-link", type: "button", onclick: () => { put(before); say("Your query is back."); this.editor.focus(); } }, "Put back what was here")] : [];
      say([out.note, out.problem ? `This query does not work yet: ${out.problem.split(/\n\s*LINE \d/)[0].trim()}` : "Check the query, then press Run."].filter(Boolean).join(" "), !!out.problem);
      this.askSaid.append(...back);
      this.editor.focus();
      this.editor.setSelectionRange(0, 0);
    } catch (e) {
      const m = (e as Error).message;
      if (!this.disposed) say(codeOf(e) === "cancelled" ? "Cancelled." : `${m.charAt(0).toUpperCase()}${m.slice(1)}${/[.!?]$/.test(m) ? "" : "."}`, codeOf(e) !== "cancelled");
    } finally {
      this.askSeq = 0;
      this.askInput.readOnly = false;
      this.askButton.textContent = "Write SQL";
    }
  }

  /** Bring the workspace back into view (it may be collapsed to its title bar). */
  reveal(): void {
    if (this.disposed) return;
    this.modal?.expand?.();
  }

  /** The grid switched tables or changed its filters, sort or hidden columns. */
  gridChanged(): void {
    if (!this.disposed) this.renderScope();
  }

  // ------------------------------------------------------------ editor size

  /** A separator under the editor sets its height (pointer or arrow keys), kept in this browser. */
  private setupEditorGrip(): void {
    let saved = EDITOR_DEFAULT;
    try { saved = Number(localStorage.getItem(EDITOR_KEY)) || EDITOR_DEFAULT; } catch { /* this page only */ }
    this.setEditorHeight(saved, false);
    const grip = this.editorGrip;
    grip.addEventListener("keydown", (e) => {
      const step = { ArrowDown: EDITOR_STEP, ArrowUp: -EDITOR_STEP }[e.key];
      const to = step ? this.editorHeight + step : e.key === "Home" ? EDITOR_MIN : e.key === "End" ? EDITOR_MAX : null;
      if (to === null) return;
      e.preventDefault();
      e.stopPropagation();
      this.setEditorHeight(to);
    });
    grip.addEventListener("pointerdown", (e) => {
      const startY = e.clientY;
      const startH = this.editorHeight;
      pointerDrag(grip, e, (m) => this.setEditorHeight(startH + m.clientY - startY));
    });
  }

  /** The drawer is at least as tall as the question, the editor, Run and a few results need. */
  private roomForEditor(): void { this.editor.closest<HTMLElement>(".dock")?.style.setProperty("--sql-editor", `${this.editorHeight}px`); }

  private setEditorHeight(h: number, persist = true): void {
    this.editorHeight = Math.round(Math.min(EDITOR_MAX, Math.max(EDITOR_MIN, h)));
    this.editor.style.height = `${this.editorHeight}px`;
    this.roomForEditor();
    this.editorGrip.setAttribute("aria-valuenow", String(this.editorHeight));
    this.editorGrip.setAttribute("aria-valuetext", `${this.editorHeight} pixels`);
    if (persist) try { localStorage.setItem(EDITOR_KEY, String(this.editorHeight)); } catch { /* this page only */ }
  }

  // ------------------------------------------------------ results / history

  private setupResultTabs(): void {
    const names = ["Results", "History"];
    this.resultTabs = names.map((name, i) => el("button", {
      type: "button", role: "tab", class: "sql-tab", id: `${this.uid}-tab-${i}`, "aria-controls": `${this.uid}-panel-${i}`,
      onclick: () => this.showTab(i),
    }, name));
    this.resultPanels = [
      el("div", { class: "sql-tabpanel", role: "tabpanel" }, this.freshEl, this.noticeEl, this.results),
      el("div", { class: "sql-tabpanel sql-history", role: "tabpanel", tabindex: -1 },
        el("div", { class: "sql-history-head" },
          el("span", { class: "muted" }, "Your runs in this workbook, newest first. Kept in this browser only."),
          el("div", { class: "spacer" }),
          this.clearHistoryBtn,
        ),
        this.historyList,
        this.historyEmpty,
      ),
    ];
    this.resultPanels.forEach((panel, i) => {
      panel.id = `${this.uid}-panel-${i}`;
      panel.setAttribute("aria-labelledby", this.resultTabs[i].id);
    });
    this.showTab(0);
    for (const tab of this.resultTabs) {
      tab.addEventListener("keydown", (e) => {
        const n = this.resultTabs.length;
        const to = e.key === "ArrowRight" ? (this.resultTab + 1) % n : e.key === "ArrowLeft" ? (this.resultTab - 1 + n) % n
          : e.key === "Home" ? 0 : e.key === "End" ? n - 1 : null;
        if (to === null) return;
        e.preventDefault();
        this.showTab(to, true);
      });
    }
  }

  private showTab(i: number, focus = false): void {
    this.resultTab = i;
    this.resultTabs.forEach((t, j) => {
      t.setAttribute("aria-selected", i === j ? "true" : "false");
      t.tabIndex = i === j ? 0 : -1;
    });
    this.resultPanels.forEach((p, j) => { p.hidden = i !== j; });
    if (focus) this.resultTabs[i].focus();
  }

  private get historyKey(): string {
    return historyKeyOf(this.host.workbookId, this.host.user);
  }

  private history(): Run[] {
    try {
      const v = JSON.parse(localStorage.getItem(this.historyKey) ?? "[]");
      return Array.isArray(v) ? v.filter((r) => typeof r?.sql === "string" && typeof r?.at === "number" && Array.isArray(r?.params)) : [];
    } catch {
      return [];
    }
  }

  /** Keep a finished run (newest first, at most HISTORY_MAX) in this browser. */
  private record(run: Omit<Run, "at">): void {
    const runs = [{ ...run, at: Date.now() }, ...this.history()].slice(0, HISTORY_MAX);
    try { localStorage.setItem(this.historyKey, JSON.stringify(runs)); } catch { /* private mode or full */ }
    this.renderHistory();
  }

  private clearHistory(): void {
    try { localStorage.removeItem(this.historyKey); } catch { /* this page only */ }
    this.renderHistory();
    this.status.textContent = "History cleared.";
  }

  private renderHistory(): void {
    const runs = this.history();
    this.historyEmpty.hidden = runs.length > 0;
    this.clearHistoryBtn.disabled = runs.length === 0;
    this.historyList.replaceChildren(...runs.map((r) => {
      const when = new Date(r.at).toLocaleString([], { dateStyle: "medium", timeStyle: "medium" });
      const outcome = r.outcome === "rows" ? `${formatCount(r.rows ?? 0)}${r.truncated ? "+" : ""} ${r.rows === 1 && !r.truncated ? "row" : "rows"} · revision ${r.revision ?? "?"}`
        : r.outcome === "error" ? `Error: ${r.message ?? ""}`
        : r.outcome === "cancelled" ? "Cancelled"
        : r.message ?? "Change applied";
      const params = r.params.map((p) => `$${p.name} = ${p.value ?? "NULL"}`).join(", ");
      return el("li", { class: "sql-history-item" },
        el("div", { class: "sql-history-meta" },
          el("time", { dateTime: new Date(r.at).toISOString() }, when),
          el("span", { class: `sql-history-outcome ${r.outcome}` }, outcome),
        ),
        el("pre", { class: "mono sql-history-sql" }, r.sql),
        params ? el("div", { class: "mono muted sql-history-params" }, params) : null,
        el("button", { class: "btn btn-small", type: "button", "aria-label": `Open in the editor: the run from ${when}`, onclick: () => this.openRun(r, when) }, "Open"),
      );
    }));
  }

  /** Put a run's SQL and parameters back in the editor; nothing runs until asked. */
  private openRun(r: Run, when: string): void {
    if (this.disposed) return;
    this.replaceEditor(r.sql);
    this.setParams(r.params);
    if (this.loaded && this.loaded.sql !== r.sql) this.loaded = null;
    this.saveDraft();
    this.updateLoaded();
    this.renderSaved();
    this.paramError.textContent = "";
    this.status.textContent = `Loaded a run from ${when}. Run it to see current results.`;
  }

  /** Replace the editor's text as one edit the browser can undo (⌘/Ctrl + Z brings the old text back). */
  private replaceEditor(text: string): void {
    const ta = this.editor;
    ta.focus();
    ta.select();
    let done = false;
    try { done = document.execCommand("insertText", false, text); } catch { done = false; }
    if (!done || ta.value !== text) {
      ta.value = text;
      ta.dispatchEvent(new Event("input"));
    }
    ta.setSelectionRange(text.length, text.length);
    this.hideSuggestions();
  }

  // ------------------------------------------------------------- scope note

  /** SQL reads whole tables. When the grid shows less (filters, hidden columns) or another
   *  order, say so, and offer that view's rows as SQL only when asked. */
  private renderScope(): void {
    const g = this.host.gridView?.() ?? null;
    this.gridView = g;
    if (!g) {
      this.scopeEl.hidden = true;
      this.scopeEl.replaceChildren();
      return;
    }
    const parts: string[] = [];
    if (g.spec.filters.length) parts.push(g.total != null ? `filtered (${formatCount(g.rows)} of ${formatCount(g.total)} rows)` : `filtered (${plural(g.rows, "row")})`);
    if (g.spec.sort.length) parts.push(`sorted by ${g.spec.sort.map((k) => k.column).join(", ")}`);
    if (g.spec.hidden.length) parts.push(`with ${plural(g.spec.hidden.length, "column")} hidden`);
    this.scopeEl.replaceChildren(
      el("span", {}, `The grid shows ${g.spec.table} ${joinAnd(parts)}. SQL reads whole tables: the grid's filters, sort and hidden columns do not apply here.`),
      el("button", { class: "btn btn-small", type: "button", onclick: () => this.queryGridRows() }, "Query the grid's rows"),
    );
    this.scopeEl.hidden = false;
  }

  /** Replace the editor's SQL with a query of the grid view's rows, as the server builds it
   *  (the view's own conditions, so both read the same rows). */
  private async queryGridRows(): Promise<void> {
    const g = this.gridView;
    if (!g) return;
    let sql: string;
    try {
      sql = await this.rpc.call("view_sql", { spec: g.spec });
    } catch (e) {
      this.inPane(e);
      return;
    }
    if (this.disposed) return;
    this.replaceEditor(sql);
    this.status.textContent = `The editor now reads the ${plural(g.rows, "row")} of ${g.spec.table} the grid shows. Run it to see them (⌘/Ctrl + Z brings back the previous SQL).`;
  }

  /** Close the workspace; whatever it is still running is cancelled. */
  close(): void {
    if (this.disposed) return;
    this.disposed = true;
    if (this.job?.id) this.rpc.cancel(this.job.id).catch(() => {});
    this.job = null;
    for (const t of this.timers) clearTimeout(t);
    this.timers.clear();
    this.modal?.close();
    this.host.closed();
  }

  /** Server events while the workspace is open. */
  onEvent(e: ServerEvent): void {
    if (this.disposed) return;
    switch (e.event) {
      case "tables_changed":
      case "table_changed":
        this.debounce("schema", () => this.loadSchema());
        if (e.event === "table_changed") this.sourceChanged(e.table);
        break;
      case "cells_changed":
        this.sourceChanged(e.table);
        break;
      case "queries_changed":
        this.loadSaved();
        break;
      case "agents_changed":
        this.debounce("ask", () => void this.loadAsk());
        break;
      case "assistant":
        if (e.update.change === "reload" && !this.askSeq) void this.loadAsk();
        break;
      case "resync":
        this.loadSchema();
        this.loadSaved();
        // Changes may have been missed while the connection was down.
        if (this.shown) this.markStale("*");
        break;
    }
  }

  private debounceTimers = new Map<string, number>();
  private debounce(key: string, fn: () => void, ms = 150): void {
    const old = this.debounceTimers.get(key);
    if (old) { clearTimeout(old); this.timers.delete(old); }
    const t = window.setTimeout(() => {
      this.timers.delete(t);
      this.debounceTimers.delete(key);
      if (!this.disposed) fn();
    }, ms);
    this.timers.add(t);
    this.debounceTimers.set(key, t);
  }

  // ------------------------------------------------------------------ draft

  /** The unsaved editor text stays in this browser only (per workbook). */
  private saveDraft(): void {
    const draft: Draft = {
      sql: this.editor.value,
      params: [...this.paramState].map(([name, s]) => ({ name, ...s })),
      saved: this.loaded?.id,
    };
    try { localStorage.setItem(this.draftKey, JSON.stringify(draft)); } catch { /* private mode or full */ }
  }

  private restoreDraft(): void {
    let draft: Draft | null = null;
    try { draft = JSON.parse(localStorage.getItem(this.draftKey) ?? "null"); } catch { draft = null; }
    if (!draft || typeof draft.sql !== "string" || !draft.sql.trim()) {
      this.editor.value = this.host.sampleSql;
      return;
    }
    this.editor.value = draft.sql;
    for (const p of Array.isArray(draft.params) ? draft.params : []) {
      if (typeof p?.name === "string") this.paramState.set(p.name, { type: p.type ?? "text", value: p.value ?? "", isNull: !!p.isNull });
    }
    if (draft.saved) this.pendingLoaded = draft.saved;
  }

  /** Saved query id from the draft, resolved once the list has loaded. */
  private pendingLoaded: string | null = null;

  // ------------------------------------------------------------- parameters

  /** One row per `$name` in the editor; values typed earlier are kept. */
  private syncParams(): void {
    const names = findParams(this.editor.value);
    if (names.join("\0") === this.paramNames.join("\0")) return;
    this.paramNames = names;
    this.paramsEl.hidden = names.length === 0;
    this.paramsEl.replaceChildren(
      el("div", { class: "sql-params-title" }, "Parameters"),
      ...names.map((name) => this.paramRow(name)),
    );
  }

  private paramRow(name: string): HTMLElement {
    let state = this.paramState.get(name);
    if (!state) {
      state = { type: "text", value: "", isNull: false };
      this.paramState.set(name, state);
    }
    const s = state;
    const id = `${this.uid}-p-${name}`;
    const type = selectBox({ id: `${id}-type`, "aria-label": `Type of $${name}` },
      ...PARAM_TYPES.map((t) => el("option", { value: t.value }, t.label)));
    type.value = s.type;
    const value = el("input", { id: `${id}-value`, class: "mono", spellcheck: false, "aria-label": `Value of $${name}`,
      placeholder: PARAM_TYPES.find((t) => t.value === s.type)?.placeholder ?? "" });
    value.value = s.value;
    value.disabled = s.isNull;
    const isNull = el("input", { type: "checkbox", id: `${id}-null` });
    isNull.checked = s.isNull;
    type.addEventListener("change", () => {
      s.type = type.value as ParamType;
      value.placeholder = PARAM_TYPES.find((t) => t.value === s.type)?.placeholder ?? "";
      this.saveDraft();
    });
    value.addEventListener("input", () => { s.value = value.value; this.saveDraft(); });
    value.addEventListener("keydown", (e) => {
      if (e.key === "Enter") { e.preventDefault(); this.run(); }
    });
    isNull.addEventListener("change", () => {
      s.isNull = isNull.checked;
      value.disabled = s.isNull;
      this.saveDraft();
    });
    return el("div", { class: "sql-param-row" },
      el("span", { class: "sql-param-name mono" }, `$${name}`),
      type,
      value,
      el("label", { class: "sql-param-null", for: `${id}-null` }, isNull, "NULL"),
    );
  }

  /** The parameters to send: values as typed (exact strings); no value is SQL NULL. */
  private params(): QueryParam[] {
    return this.paramNames.map((name) => {
      const s = this.paramState.get(name) ?? { type: "text" as const, value: "", isNull: false };
      return s.isNull ? { name, type: s.type } : { name, type: s.type, value: s.value };
    });
  }

  private setParams(params: QueryParam[]): void {
    for (const p of params) this.paramState.set(p.name, { type: p.type, value: p.value ?? "", isNull: p.value === undefined || p.value === null });
    this.paramNames = [];
    this.syncParams();
  }

  // ------------------------------------------------------------------ jobs

  /**
   * Run `work` as the workspace's current request: status, progress and Cancel follow it.
   * A preview still running is cancelled first (its reply is then ignored); another kind
   * of request must finish or be cancelled before a new one starts.
   */
  private async track<T>(label: string, kind: Job["kind"], work: (opts: CallOptions) => Promise<T>): Promise<{ seq: number; value: T } | { seq: number; error: unknown }> {
    const seq = ++this.runSeq;
    const job: Job = { seq, id: 0, label, kind };
    this.job = job;
    this.status.textContent = `${label}…`;
    this.cancelBtn.hidden = false;
    this.cancelBtn.disabled = false;
    this.cancelBtn.removeAttribute("aria-busy");
    try {
      const value = await work({
        onSent: (id) => { job.id = id; },
        onProgress: (pct) => { if (this.job === job && !job.cancelling) this.status.textContent = `${label}… ${Math.round(pct)}%`; },
      });
      return { seq, value };
    } catch (error) {
      return { seq, error };
    } finally {
      if (this.job === job) {
        this.job = null;
        this.cancelBtn.hidden = true;
      }
    }
  }

  /** Can a new request start? A running preview is superseded; anything else is not. */
  private claim(): boolean {
    if (this.disposed) return false;
    if (!this.job) return true;
    if (this.job.kind === "query") {
      if (this.job.id) this.rpc.cancel(this.job.id).catch(() => {});
      this.job = null;
      return true;
    }
    this.inPane(new Error(`Wait for “${this.job.label}” to finish, or cancel it`));
    return false;
  }

  /** U.11a: a cancel is pending until the server answers the request (with "cancelled", or
   *  its result if it finished first): until then it says Cancelling… and cannot be repeated. */
  private cancel(): void {
    const job = this.job;
    if (!job?.id || job.cancelling) return;
    job.cancelling = true;
    this.status.textContent = "Cancelling…";
    this.cancelBtn.disabled = true;
    this.cancelBtn.setAttribute("aria-busy", "true");
    this.rpc.cancel(job.id).catch(() => {});
  }

  private current(seq: number): boolean {
    return !this.disposed && seq === this.runSeq;
  }

  /** An error reply: parameters next to the editor, everything else in the results. */
  /** U.11a: an error of something done in the workspace shows next to Run, not only in a toast;
   *  the results shown stay. */
  private inPane(e: unknown): void {
    toastError(e);
    this.status.textContent = e instanceof Error ? e.message : String(e);
  }

  private showError(e: unknown): void {
    const message = (e as Error).message;
    if (codeOf(e) === "cancelled") {
      this.status.textContent = "Cancelled.";
      return;
    }
    this.status.textContent = "";
    if (codeOf(e) === "bad_parameter") {
      this.paramError.textContent = message;
      return;
    }
    this.noticeEl.hidden = true;
    this.freshEl.hidden = true;
    this.shown = null;
    this.results.replaceChildren(el("pre", { class: "sql-error", role: "alert" }, message));
  }

  // -------------------------------------------------------------------- run

  /** Preview the statement (the editor's, or `again`: a shown result's own SQL and
   *  parameters); a change (INSERT/UPDATE/DELETE) is applied only after confirmation. Every
   *  finished run goes into the history. */
  async run(live = false, again?: { sql: string; params: QueryParam[] }): Promise<void> {
    if (!this.claim()) return;
    this.hideSuggestions();
    const sql = again?.sql ?? this.editor.value;
    const params = again?.params ?? this.params();
    this.paramError.textContent = "";
    this.showTab(0);
    const out = await this.track("Running", "query", (opts) => this.rpc.request("query", { sql, params, limit: PREVIEW_ROWS }, opts));
    if (!this.current(out.seq)) return;
    if ("error" in out) {
      const code = codeOf(out.error);
      if (code === "sql_change") {
        await this.applyChange(sql, params);
        return;
      }
      if (code === "cancelled") this.record({ sql, params, outcome: "cancelled" });
      else this.record({ sql, params, outcome: "error", message: firstLine((out.error as Error).message) });
      this.showError(out.error);
      return;
    }
    const r = out.value;
    this.record({ sql, params, outcome: "rows", rows: r.rows.length, truncated: r.truncated, revision: r.revision });
    this.showResult(sql, params, r, live);
    // In the drawer they can be below its edge.
    const box = this.results.closest(".sql-main");
    if (!live && box && this.results.getBoundingClientRect().top > box.getBoundingClientRect().bottom - 120) box.scrollTop += this.results.getBoundingClientRect().top - box.getBoundingClientRect().top - 130;
  }

  private showResult(sql: string, params: QueryParam[], r: QueryResult, live: boolean): void {
    this.shown = { sql, params, result: r, live };
    this.readAt = Date.now();
    this.staleSources.clear();
    const n = r.rows.length;
    this.status.textContent = `${formatCount(n)}${r.truncated ? "+" : ""} ${n === 1 && !r.truncated ? "row" : "rows"} · ${formatCount(Math.round(r.elapsed_ms))} ms · revision ${r.revision}`;
    this.noticeEl.hidden = !r.truncated;
    this.noticeEl.textContent = r.truncated
      ? `Showing the first ${formatCount(n)} rows — the result has more. Export to get every row.`
      : "";
    this.renderFresh();
    if (!r.columns.length) {
      this.results.replaceChildren(el("p", { class: "muted" }, "The query returned no columns."));
      return;
    }
    const table = el("table", { class: "result-table" },
      el("thead", {}, el("tr", {}, ...r.columns.map((c) => el("th", { scope: "col", title: c.sql_type }, c.name)))),
      el("tbody", {}, ...r.rows.map((row) => el("tr", {}, ...row.map((v, i) => {
        const kind = r.columns[i].kind;
        return v === null
          ? el("td", { class: "null" }, "NULL")
          : el("td", { class: isNumericKind(kind) ? "num" : "" }, formatValue(v, kind));
      })))),
    );
    this.results.replaceChildren(table, ...(n === 0 ? [el("p", { class: "muted" }, "No rows.")] : []));
  }

  /** The line above every result: the tables it read, the revision and time it read them
   *  at, and once one of those tables changes, that it is stale, with a way to run it again. */
  private renderFresh(): void {
    const s = this.shown;
    if (!s) {
      this.freshEl.hidden = true;
      return;
    }
    const tables = s.result.sources.map((x) => x.table);
    const read = `read ${tables.length ? tables.join(", ") : "no tables"} at revision ${s.result.revision} · ${clock(this.readAt)}`;
    const stale = this.staleSources.size > 0;
    const why = this.staleSources.has("*")
      ? "the connection was interrupted, so the data may have changed"
      : `${[...this.staleSources].join(", ")} changed since this result`;
    this.freshEl.hidden = false;
    this.freshEl.classList.toggle("sql-live", s.live);
    this.freshEl.classList.toggle("stale", stale);
    this.freshEl.replaceChildren(
      el("span", {}, s.live ? `Live · ${read}` : `R${read.slice(1)}`),
      ...(stale ? [
        el("strong", { class: "sql-stale" }, `Stale — ${why}`),
        el("button", { class: "btn btn-small", type: "button", onclick: () => this.run(s.live, { sql: s.sql, params: s.params }) },
          s.live ? "Refresh result" : "Run again"),
      ] : []),
    );
  }

  private sourceChanged(table: string): void {
    const t = table.toLowerCase();
    const source = this.shown?.result.sources.find((x) => x.table.toLowerCase() === t);
    if (source) this.markStale(source.table);
  }

  private markStale(table: string): void {
    this.staleSources.add(table);
    this.renderFresh();
  }

  /** The statement changes data: say so, and apply it only if the user agrees. */
  private async applyChange(sql: string, params: QueryParam[]): Promise<void> {
    this.status.textContent = "";
    const keyword = /^\s*(?:--[^\n]*\n\s*|\/\*[\s\S]*?\*\/\s*)*(\w+)/.exec(sql)?.[1]?.toUpperCase() ?? "This statement";
    const ok = await confirmDialog(
      "Apply this change?",
      `This statement changes table data (${keyword}). It is applied as one change of the workbook, recorded in its history, and other people see it at once. Apply it?`,
      "Apply change",
    );
    if (this.disposed) return;
    if (!ok) {
      this.status.textContent = "Not applied — nothing changed.";
      return;
    }
    if (!this.claim()) return;
    const out = await this.track("Applying change", "other", (opts) => this.rpc.request("sql_change", { sql, params }, opts));
    if (!this.current(out.seq)) return;
    if ("error" in out) {
      const code = codeOf(out.error);
      this.record(code === "cancelled" ? { sql, params, outcome: "cancelled" } : { sql, params, outcome: "error", message: firstLine((out.error as Error).message) });
      this.showError(out.error);
      return;
    }
    const c = out.value;
    const rows = plural(c.rows, "row");
    const what = c.kind === "insert" ? `Inserted ${rows} into ${c.table}`
      : c.kind === "delete" ? `Deleted ${rows} from ${c.table}`
      : `Updated ${rows} in ${c.table}`;
    this.status.textContent = what;
    this.record({ sql, params, outcome: "change", message: what });
    this.shown = null;
    this.noticeEl.hidden = true;
    this.freshEl.hidden = true;
    this.results.replaceChildren(el("p", { class: "sql-applied" }, `${what}. Run a SELECT to see the data.`));
    toast(what, "success");
  }

  // ---------------------------------------------------------------- export

  private async exportResult(): Promise<void> {
    const v = await formDialog("Export the query result", [
      { name: "format", label: "Format", type: "select", value: "csv", options: [
        { value: "csv", label: "CSV" }, { value: "csv_excel", label: "CSV for Excel or Sheets" }, { value: "parquet", label: "Parquet" }, { value: "arrow", label: "Arrow" }, { value: "json", label: "JSON lines" },
      ], hint: "Writes every row of the result (not only the preview) from one consistent snapshot, then downloads the file once. \"CSV for Excel or Sheets\" puts a ' before text that a spreadsheet would run as a formula." },
    ], "Export");
    if (!v || !this.claim()) return;
    const sql = this.editor.value;
    const params = this.params();
    this.paramError.textContent = "";
    const format = v.format as "csv" | "csv_excel" | "parquet" | "arrow" | "json";
    const out = await this.track("Exporting", "other", (opts) => this.rpc.request("export_query", { sql, params, format }, opts));
    if (!this.current(out.seq)) return;
    if ("error" in out) {
      this.showError(out.error);
      return;
    }
    const x = out.value;
    this.host.download(api.downloadUrl(this.host.workbookId, x.download));
    const s = this.shown;
    const changed = s && s.sql === sql && sameParams(s.params, params) && s.result.revision !== x.revision
      ? ` The data changed since the preview (revision ${s.result.revision}); the file holds revision ${x.revision}.`
      : "";
    const msg = `Exported ${plural(x.rows, "row")} (revision ${x.revision})`;
    this.status.textContent = msg;
    toast(`${msg}.${changed}`, "success", changed ? 10_000 : 4000);
  }

  // ------------------------------------------------------- table and sheet

  /** The saved query version the editor holds unchanged, to record where a table came from. */
  private origin(sql: string, params: QueryParam[]): { saved?: string; version?: number } {
    const l = this.loaded;
    return l && l.sql === sql && sameParams(l.params, params) ? { saved: l.id, version: l.version } : {};
  }

  private async toTable(): Promise<void> {
    const v = await formDialog("Save result as a table", [{ name: "name", label: "Table name", value: "query_result",
      hint: "Keeps every row of the result as a new table: a snapshot that records the query, so it can be refreshed later. It does not change by itself when the sources do." }],
    "Create table");
    if (!v || !this.claim()) return;
    const sql = this.editor.value;
    const params = this.params();
    this.paramError.textContent = "";
    const out = await this.track("Creating table", "other", (opts) =>
      this.rpc.request("create_table_from_query", { name: v.name, sql, params, ...this.origin(sql, params) }, opts));
    if (!this.current(out.seq)) return;
    if ("error" in out) {
      if (codeOf(out.error) === "cancelled") this.status.textContent = "Cancelled.";
      else if (codeOf(out.error) === "bad_parameter") this.showError(out.error);
      else this.inPane(out.error);
      return;
    }
    const info = out.value;
    this.close();
    await this.host.openTable(info.name);
    toast(`Created ${info.name} (${plural(info.row_count, "row")}, a snapshot of the query)`, "success");
  }

  private async toSheet(): Promise<void> {
    const limit = formatCount(this.host.sheetCopyRows);
    const v = await formDialog("Open result in a new sheet", [{ name: "name", label: "Sheet name", value: "Query result",
      hint: `Copies at most the first ${limit} rows (fewer for very wide results). If the result has more, you are asked before anything is left out. Use “Save as table” to keep every row.` }],
    "Create sheet");
    if (!v) return;
    await this.copyToSheet(v.name, false);
  }

  private async copyToSheet(name: string, allowTruncation: boolean): Promise<void> {
    if (!this.claim()) return;
    const sql = this.editor.value;
    const params = this.params();
    this.paramError.textContent = "";
    const out = await this.track("Creating sheet", "other", (opts) =>
      this.rpc.request("create_sheet_from_query", { name, sql, params, allow_truncation: allowTruncation }, opts));
    if (!this.current(out.seq)) return;
    if ("error" in out) {
      const code = codeOf(out.error);
      if (code === "too_large" && !allowTruncation) {
        this.status.textContent = "";
        const n = /at most (\d+) rows/.exec((out.error as Error).message)?.[1];
        const rows = formatCount(n ? Number(n) : this.host.sheetCopyRows);
        const choice = await choiceDialog(
          `Copy only the first ${rows} rows?`,
          `The result has more than ${rows} rows, and a sheet holds at most ${rows} rows of it. Copying would leave the other rows out. To keep every row, save the result as a table instead.`,
          [{ value: "table", label: "Save as table instead" }, { value: "truncate", label: `Copy first ${rows} rows`, primary: true }],
        );
        if (this.disposed) return;
        if (choice === "truncate") await this.copyToSheet(name, true);
        else if (choice === "table") await this.toTable();
        else this.status.textContent = "Nothing was copied.";
        return;
      }
      if (code === "cancelled") this.status.textContent = "Cancelled.";
      else if (code === "bad_parameter") this.showError(out.error);
      else this.inPane(out.error);
      return;
    }
    this.close();
    await this.host.openSheet(out.value);
  }

  // ---------------------------------------------------------- saved queries

  /** Open saved query `id` (from the workbook explorer), once the list has loaded. */
  async openQuery(id: string): Promise<void> {
    if (!this.saved.some((q) => q.id === id)) await this.loadSaved();
    const q = this.saved.find((x) => x.id === id);
    if (q) this.openSaved(q);
  }

  private async loadSaved(): Promise<void> {
    try {
      this.saved = await this.rpc.call("saved_queries");
    } catch {
      return;
    }
    if (this.disposed) return;
    if (this.pendingLoaded) {
      const q = this.saved.find((x) => x.id === this.pendingLoaded);
      this.pendingLoaded = null;
      if (q) this.loaded = { id: q.id, name: q.name, kind: q.kind, version: q.version, latest: q.version, sql: q.sql, params: q.params };
    }
    if (this.loaded) {
      const q = this.saved.find((x) => x.id === this.loaded!.id);
      if (!q) this.loaded = null;
      else Object.assign(this.loaded, { name: q.name, kind: q.kind, latest: q.version });
    }
    this.renderSaved();
    this.updateLoaded();
  }

  private renderSaved(): void {
    if (!this.saved.length) {
      this.savedList.replaceChildren(el("li", { class: "muted sql-empty" }, "None yet. Save a query to keep it in this workbook."));
      return;
    }
    this.savedList.replaceChildren(...this.saved.map((q) => {
      const more = el("button", { class: "icon-btn sql-saved-more", "aria-label": `More actions for ${q.name}`, title: "More actions",
        "aria-haspopup": "menu", onclick: () => {
          const r = more.getBoundingClientRect();
          showMenu([
            { label: "Open", action: () => this.openSaved(q) },
            { label: "Versions…", action: () => this.showVersions(q) },
            { label: "Rename…", action: () => this.renameSaved(q) },
            "sep",
            { label: "Delete", danger: true, action: () => this.deleteSaved(q) },
          ], r.left, r.bottom + 4);
        } }, "⋯");
      return el("li", { class: `sql-saved${this.loaded?.id === q.id ? " current" : ""}` },
        el("button", { class: "sql-saved-open", title: q.kind === "live" ? "Live query: opening it runs it on current data" : "Saved query: opening it loads the SQL",
          onclick: () => this.openSaved(q) },
          el("span", { class: "sql-saved-name" }, q.name),
          el("span", { class: `kind-badge kind-${q.kind}` }, KIND_LABEL[q.kind]),
          el("span", { class: "muted sql-saved-version" }, `v${q.version}`),
        ),
        more,
      );
    }));
  }

  /** "Editing …" line above the editor. */
  private updateLoaded(): void {
    const l = this.loaded;
    if (!l) {
      this.loadedEl.textContent = "Unsaved query · the draft is kept in this browser only";
      return;
    }
    const changed = l.sql !== this.editor.value || !sameParams(l.params, this.params());
    const old = l.version !== l.latest ? ` (latest is v${l.latest})` : "";
    this.loadedEl.replaceChildren(
      el("span", {}, `${KIND_LABEL[l.kind]} “${l.name}” · v${l.version}${old}${changed ? " · edited, not saved" : ""}`),
    );
  }

  private openSaved(q: { id: string; name: string; kind: QueryKind; version: number; latest?: number; sql: string; params: QueryParam[] }): void {
    if (this.disposed) return;
    this.editor.value = q.sql;
    this.setParams(q.params);
    this.loaded = { id: q.id, name: q.name, kind: q.kind, version: q.version, latest: q.latest ?? q.version, sql: q.sql, params: q.params };
    this.saveDraft();
    this.updateLoaded();
    this.renderSaved();
    this.paramError.textContent = "";
    this.editor.focus();
    if (q.kind === "live") {
      this.run(true);
    } else {
      this.shown = null;
      this.noticeEl.hidden = true;
      this.freshEl.hidden = true;
      this.status.textContent = `Loaded “${q.name}” (v${q.version}).`;
      this.results.replaceChildren(el("p", { class: "muted" }, "A saved query keeps the SQL only. Run it to see current results."));
    }
  }

  private async saveQuery(asNew: boolean): Promise<void> {
    const sql = this.editor.value;
    const params = this.params();
    const l = this.loaded;
    if (l && !asNew) {
      try {
        const q = await this.rpc.call("save_query", { saved: l.id, name: l.name, kind: l.kind, sql, params });
        const fresh = q.version > l.latest;
        this.loaded = { id: q.id, name: q.name, kind: q.kind, version: q.version, latest: q.version, sql: q.sql, params: q.params };
        toast(fresh ? `Saved “${q.name}” as version ${q.version}` : `No changes since version ${q.version} of “${q.name}”`, "success");
        this.afterSave();
      } catch (e) {
        this.inPane(e);
      }
      return;
    }
    let savedQuery: SavedQuery | null = null;
    const v = await formDialog(asNew ? "Save as a new query" : "Save query", [
      { name: "name", label: "Name", value: l && asNew ? `${l.name} copy` : "",
        hint: "Saved in this workbook — visible to anyone who can open it. Your unsaved draft stays in this browser only." },
      { name: "kind", label: "Kind", type: "select", value: l?.kind ?? "query", options: [
        { value: "query", label: "Saved query — keeps the SQL; opening it loads the text" },
        { value: "live", label: "Live query — opening it runs it on current data" },
      ], hint: "Neither is a copy of the data: to keep a snapshot of the rows, use “Save as table”." },
    ], "Save", async (vals) => {
      if (!vals.name.trim()) return wrong("name", "Give the query a name");
      try {
        savedQuery = await this.rpc.call("save_query", { name: vals.name.trim(), kind: vals.kind as QueryKind, sql, params });
        return null;
      } catch (e) {
        return (e as Error).message;
      }
    });
    const q = savedQuery as SavedQuery | null;
    if (!v || !q || this.disposed) return;
    this.loaded = { id: q.id, name: q.name, kind: q.kind, version: q.version, latest: q.version, sql: q.sql, params: q.params };
    toast(`Saved “${q.name}” (${KIND_LABEL[q.kind].toLowerCase()}, version ${q.version})`, "success");
    this.afterSave();
  }

  private afterSave(): void {
    this.saveDraft();
    this.updateLoaded();
    this.loadSaved();
  }

  private async renameSaved(q: SavedQuery): Promise<void> {
    await formDialog("Rename saved query", [{ name: "name", label: "Name", value: q.name }], "Rename", async (vals) => {
      try {
        await this.rpc.call("rename_query", { saved: q.id, name: vals.name.trim() });
        return null;
      } catch (e) {
        return (e as Error).message;
      }
    });
    await this.loadSaved();
  }

  private async deleteSaved(q: SavedQuery): Promise<void> {
    const ok = await confirmDialog(`Delete the saved query “${q.name}”?`,
      "Its SQL and every version are removed from this workbook. Tables made from it keep their rows.");
    if (!ok) return;
    try {
      await this.rpc.call("delete_query", { saved: q.id });
      if (this.loaded?.id === q.id) this.loaded = null;
      this.saveDraft();
      await this.loadSaved();
    } catch (e) {
      this.inPane(e);
    }
  }

  private async showVersions(q: SavedQuery): Promise<void> {
    let versions;
    try {
      versions = await this.rpc.call("query_versions", { saved: q.id });
    } catch (e) {
      this.inPane(e);
      return;
    }
    if (this.disposed) return;
    const closeBtn = el("button", { class: "btn btn-primary", onclick: () => modal.close() }, "Close");
    const rows = [...versions].reverse().map((v) =>
      el("tr", {},
        el("th", { scope: "row" }, `v${v.version}`),
        el("td", {}, shortStamp(v.created_at)),
        el("td", { class: "muted" }, `revision ${v.revision}`),
        el("td", { class: "mono sql-version-sql", title: v.sql }, v.sql.length > 80 ? `${v.sql.slice(0, 80)}…` : v.sql),
        el("td", {}, el("button", { class: "btn", "aria-label": `Open version ${v.version}`, onclick: () => {
          modal.close();
          this.openSaved({ id: q.id, name: q.name, kind: q.kind, version: v.version, latest: q.version, sql: v.sql, params: v.params });
        } }, "Open")),
      ));
    const modal = openModal(
      el("div", { class: "dialog dialog-wide" },
        el("h2", {}, `Versions of “${q.name}”`),
        el("p", {}, "Every saved change of the SQL or its parameters is a version; versions never change. Opening an old one and saving makes it the newest version."),
        el("div", { class: "sql-versions" },
          el("table", { class: "result-table" },
            el("thead", {}, el("tr", {}, ...["Version", "Saved", "Revision", "SQL", ""].map((h) => el("th", { scope: "col" }, h)))),
            el("tbody", {}, ...rows),
          ),
        ),
        el("div", { class: "dialog-actions" }, closeBtn),
      ),
      () => modal.close(),
    );
    closeBtn.focus();
  }

  // ----------------------------------------------------------------- schema

  private async loadSchema(): Promise<void> {
    let schema: TableSchema[];
    try {
      schema = await this.rpc.call("schema");
    } catch {
      return;
    }
    if (this.disposed) return;
    this.schema = schema.filter((t) => !isInternal(t.name)).map((t) => ({ ...t, columns: t.columns.filter((c) => !isInternal(c.name)) }));
    this.renderTree();
  }

  private renderTree(): void {
    const hadFocus = this.tree.contains(document.activeElement);
    if (!this.schema.length) {
      this.tree.replaceChildren(el("li", { role: "none", class: "muted sql-empty" }, "No tables yet. Import a file to query it."));
      return;
    }
    const known = new Set(this.schema.map((t) => t.name));
    for (const name of [...this.expanded]) if (!known.has(name)) this.expanded.delete(name);
    // Each tree item is a row named by its own text ("sales 4 rows", "id BIGINT"); a
    // table's columns are a group next to it, at aria-level 2.
    this.tree.replaceChildren(...this.schema.map((t) => {
      const open = this.expanded.has(t.name);
      const item = el("div", { class: "sql-tree-row", role: "treeitem", "aria-expanded": open ? "true" : "false", "aria-level": "1",
        "data-key": `t:${t.name}`, "data-insert": quoteIdent(t.name), tabindex: -1, title: "Insert at the cursor" },
      el("span", { class: "sql-twisty", "aria-hidden": "true", title: open ? "Collapse" : "Expand",
        onclick: (e: Event) => { e.stopPropagation(); this.toggle(t.name); } }, open ? "▾" : "▸"),
      el("span", { class: "sql-tree-name" }, t.name),
      el("span", { class: "muted sql-tree-detail" }, plural(t.row_count, "row")),
      );
      item.addEventListener("click", () => this.insertFromTree(item));
      return el("li", { role: "none" },
        item,
        el("ul", { role: "group", hidden: !open, "aria-label": `Columns of ${t.name}` }, ...t.columns.map((c) => {
          const col = el("div", { class: "sql-tree-row", role: "treeitem", "aria-level": "2", tabindex: -1,
            "data-key": `c:${t.name}\0${c.name}`, "data-insert": quoteIdent(c.name), title: "Insert at the cursor" },
          el("span", { class: "sql-tree-name" }, c.name),
          c.formula ? el("span", { class: "sql-formula", title: `Formula column: ${c.formula}`, "aria-hidden": "true" }, "ƒ") : null,
          el("span", { class: "muted sql-tree-detail" }, c.sql_type),
          c.formula ? el("span", { class: "sr-only" }, "formula column") : null,
          );
          col.addEventListener("click", () => this.insertFromTree(col));
          return el("li", { role: "none" }, col);
        })),
      );
    }));
    const items = this.visibleItems();
    const target = items.find((i) => i.dataset.key === this.treeFocus) ?? items[0];
    if (target) target.tabIndex = 0;
    if (hadFocus) target?.focus();
  }

  /** Tree items that are visible (columns of collapsed tables are not). */
  private visibleItems(): HTMLElement[] {
    return [...this.tree.querySelectorAll<HTMLElement>('[role="treeitem"]')].filter((i) => !i.closest('[role="group"][hidden]'));
  }

  private focusItem(item: HTMLElement | undefined): void {
    if (!item) return;
    for (const i of this.tree.querySelectorAll<HTMLElement>('[role="treeitem"]')) i.tabIndex = -1;
    item.tabIndex = 0;
    this.treeFocus = item.dataset.key ?? "";
    item.focus();
  }

  private toggle(table: string, open?: boolean): void {
    const now = open ?? !this.expanded.has(table);
    if (now) this.expanded.add(table);
    else this.expanded.delete(table);
    this.treeFocus = `t:${table}`;
    this.renderTree();
  }

  private treeKey(e: KeyboardEvent): void {
    const items = this.visibleItems();
    const item = (e.target as HTMLElement).closest<HTMLElement>('[role="treeitem"]');
    if (!item) return;
    const i = items.indexOf(item);
    const isTable = item.getAttribute("aria-level") === "1";
    const table = isTable ? item : item.closest('[role="group"]')?.previousElementSibling as HTMLElement | null ?? null;
    const tableName = (table?.dataset.key ?? "").slice(2);
    switch (e.key) {
      case "ArrowDown": this.focusItem(items[Math.min(items.length - 1, i + 1)]); break;
      case "ArrowUp": this.focusItem(items[Math.max(0, i - 1)]); break;
      case "Home": this.focusItem(items[0]); break;
      case "End": this.focusItem(items[items.length - 1]); break;
      case "ArrowRight":
        if (isTable && !this.expanded.has(tableName)) {
          this.toggle(tableName, true);
          this.focusItem(this.visibleItems().find((x) => x.dataset.key === `t:${tableName}`));
        } else if (isTable) {
          this.focusItem(items[i + 1]?.getAttribute("aria-level") === "2" ? items[i + 1] : item);
        }
        break;
      case "ArrowLeft":
        if (isTable && this.expanded.has(tableName)) {
          this.toggle(tableName, false);
          this.focusItem(this.visibleItems().find((x) => x.dataset.key === `t:${tableName}`));
        } else if (!isTable && table) {
          this.focusItem(table);
        }
        break;
      case "Enter":
      case " ":
        this.insertFromTree(item);
        break;
      default:
        return;
    }
    e.preventDefault();
    e.stopPropagation();
  }

  /** Insert the item's quoted name at the editor's cursor and go back to typing. */
  private insertFromTree(item: HTMLElement): void {
    const text = item.dataset.insert;
    if (!text) return;
    this.treeFocus = item.dataset.key ?? "";
    this.insertAt(text, this.editor.selectionStart, this.editor.selectionEnd);
  }

  private insertAt(text: string, start: number, end: number): void {
    this.editor.focus();
    this.editor.setRangeText(text, start, end, "end");
    this.editor.dispatchEvent(new Event("input"));
    this.hideSuggestions();
  }

  // ------------------------------------------------------------- completion

  private editorKey(e: KeyboardEvent): void {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      this.run();
      return;
    }
    if ((e.metaKey || e.ctrlKey) && e.key === " ") {
      e.preventDefault();
      this.complete(true);
      return;
    }
    if (this.listbox.hidden) return;
    switch (e.key) {
      case "ArrowDown":
        this.setActive((this.activeSuggestion + 1) % this.suggestions.length);
        break;
      case "ArrowUp":
        this.setActive((this.activeSuggestion - 1 + this.suggestions.length) % this.suggestions.length);
        break;
      case "Enter":
      case "Tab":
        this.accept(this.activeSuggestion);
        break;
      case "Escape":
        this.hideSuggestions();
        break;
      default:
        return;
    }
    e.preventDefault();
    e.stopPropagation();
  }

  /** Offer names for the identifier before the cursor (`explicit`: Ctrl+Space). */
  private complete(explicit: boolean): void {
    const ta = this.editor;
    const c = ta.selectionStart === ta.selectionEnd ? completionAt(ta.value, ta.selectionStart) : null;
    if (!c) {
      this.hideSuggestions();
      return;
    }
    const list = this.suggest(c, ta.value);
    // Nothing to add when the only match is what is already typed.
    if (!list.length || (!explicit && list.length === 1 && list[0].insert === ta.value.slice(c.start, ta.selectionStart))) {
      this.hideSuggestions();
      return;
    }
    this.completion = c;
    this.suggestions = list;
    this.listbox.replaceChildren(...list.map((s, i) =>
      el("li", { role: "option", id: `${this.uid}-opt-${i}`, "aria-selected": "false",
        onmousedown: (e: MouseEvent) => { e.preventDefault(); this.accept(i); } },
      el("span", { class: "sql-suggest-label" }, s.label),
      el("span", { class: "muted sql-suggest-detail" }, s.detail))));
    this.listbox.hidden = false;
    this.editor.setAttribute("aria-expanded", "true");
    this.setActive(0);
    this.placeListbox(c.start);
  }

  private suggest(c: Completion, sql: string): Suggestion[] {
    const p = c.prefix.toLowerCase();
    const match = (name: string) => !isInternal(name) && name.toLowerCase().startsWith(p);
    const out: Suggestion[] = [];
    const seen = new Set<string>();
    const add = (label: string, detail: string) => {
      if (seen.has(label) || out.length >= MAX_SUGGESTIONS) return;
      seen.add(label);
      out.push({ label, insert: quoteIdent(label), detail });
    };
    const tables = this.schema.filter((t) => match(t.name));
    const columnsOf = (list: TableSchema[]) => {
      for (const t of list) for (const col of t.columns) if (match(col.name)) add(col.name, `${col.sql_type} · ${t.name}`);
    };
    if (c.qualifier) {
      const q = c.qualifier.toLowerCase();
      const t = this.schema.filter((x) => x.name.toLowerCase() === q);
      columnsOf(t.length ? t : this.schema);
      return out;
    }
    if (c.afterTableKeyword) {
      for (const t of tables) add(t.name, `table · ${formatCount(t.row_count)} rows`);
      return out;
    }
    const mentioned = mentionedNames(sql);
    const inUse = this.schema.filter((t) => mentioned.has(t.name.toLowerCase()));
    columnsOf(inUse);
    for (const t of tables) add(t.name, `table · ${formatCount(t.row_count)} rows`);
    columnsOf(this.schema.filter((t) => !inUse.includes(t)));
    return out;
  }

  private setActive(i: number): void {
    this.activeSuggestion = i;
    [...this.listbox.children].forEach((o, j) => {
      o.setAttribute("aria-selected", j === i ? "true" : "false");
      o.classList.toggle("active", j === i);
      if (j === i) (o as HTMLElement).scrollIntoView?.({ block: "nearest" });
    });
    this.editor.setAttribute("aria-activedescendant", `${this.uid}-opt-${i}`);
  }

  private accept(i: number): void {
    const s = this.suggestions[i];
    const c = this.completion;
    if (!s || !c) return;
    this.insertAt(s.insert, c.start, this.editor.selectionStart);
  }

  private hideSuggestions(): void {
    if (this.listbox.hidden) return;
    this.listbox.hidden = true;
    this.listbox.replaceChildren();
    this.suggestions = [];
    this.completion = null;
    this.editor.setAttribute("aria-expanded", "false");
    this.editor.removeAttribute("aria-activedescendant");
  }

  private placeListbox(at: number): void {
    const ta = this.editor;
    const pos = caretCoords(ta, at);
    const wrap = ta.parentElement!;
    const left = Math.max(0, Math.min(ta.offsetLeft + pos.left, wrap.clientWidth - 260));
    const top = ta.offsetTop + Math.min(pos.top + pos.height + 4, ta.clientHeight);
    this.listbox.style.left = `${left}px`;
    this.listbox.style.top = `${top}px`;
  }
}
