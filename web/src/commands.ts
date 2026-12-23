/**
 * The workbook's single command and shortcut registry. Menus, the command palette, the
 * shortcut help and grid key handling all read it, so a key is bound in one place with its
 * context and enabled state. Keys the browser or OS keeps (new tab, close tab, Spotlight,
 * input-source switching) are never bound; see docs/KEYBOARD.md.
 */
import { icon, type IconName } from "./icons";
import { el, openModal } from "./ui";

/** Where focus is when the key is pressed. `grid`: the spreadsheet grid; `editor`: a cell
 *  or formula editor (its keys are handled there and listed here for help and audits). */
type CommandContext = "grid" | "editor";

interface Shortcut {
  /** `KeyboardEvent.key`, compared case-insensitively for letters. */
  key: string;
  /** Cmd on macOS, Ctrl elsewhere (either is accepted, as before). */
  mod?: boolean;
  /** The Control key itself, also on macOS. */
  ctrl?: boolean;
  shift?: boolean;
  alt?: boolean;
}

export interface Command {
  id: string;
  label: string;
  group: string;
  shortcuts: Shortcut[];
  contexts: CommandContext[];
  /** Why the command cannot run now (null when it can). */
  unavailable?: () => string | null;
  /** Commands the editor handles itself have no `run` here. */
  run?: () => void | Promise<void>;
  /** Known conflicts on some systems, shown in the shortcut help. */
  note?: string;
}

export const isMac = () => /Mac|iPhone|iPad/.test(navigator.platform);

function shortcutLabel(s: Shortcut, mac = isMac()): string {
  const parts: string[] = [];
  if (s.ctrl) parts.push(mac ? "⌃" : "Ctrl");
  if (s.mod) parts.push(mac ? "⌘" : "Ctrl");
  if (s.alt) parts.push(mac ? "⌥" : "Alt");
  if (s.shift) parts.push(mac ? "⇧" : "Shift");
  const key = s.key === " " ? "Space" : s.key.length === 1 ? s.key.toUpperCase() : s.key;
  parts.push(key);
  return mac ? parts.join("") : parts.join("+");
}

/** The letter a key event stands for: `key` for Latin layouts (AZERTY's A is A), the
 *  physical `code` when the layout produces another script (Cyrillic с on the C key). */
function eventLetter(e: KeyboardEvent): string {
  const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  if (k.length === 1 && /[a-z]/.test(k)) return k;
  if (k.length === 1 && /\p{L}/u.test(k) && /^Key[A-Z]$/.test(e.code)) return e.code.slice(3).toLowerCase();
  return k;
}

export function matches(s: Shortcut, e: KeyboardEvent): boolean {
  const mod = e.metaKey || e.ctrlKey;
  // `ctrl` shortcuts need the Control key; `mod` ones accept Cmd or Ctrl.
  if (s.ctrl ? !e.ctrlKey || e.metaKey : !!s.mod !== mod) return false;
  if (!!s.shift !== e.shiftKey || !!s.alt !== e.altKey) return false;
  const want = s.key.length === 1 ? s.key.toLowerCase() : s.key;
  // Shift changes some printed characters (Shift+/ is ?); compare the unshifted key too.
  return eventLetter(e) === want || (s.key === "/" && e.code === "Slash");
}

export class CommandRegistry {
  private commands: Command[] = [];

  register(...commands: Command[]): void {
    for (const c of commands) {
      if (this.commands.some((x) => x.id === c.id)) throw new Error(`duplicate command ${c.id}`);
      this.commands.push(c);
    }
  }

  list(): readonly Command[] {
    return this.commands;
  }

  /** Run command `id` (nothing if there is none, or it has no `run`). */
  run(id: string): void | Promise<void> {
    return this.commands.find((c) => c.id === id)?.run?.();
  }

  /** Two commands bound to the same key in the same context. */
  conflicts(): string[] {
    const seen = new Map<string, string>();
    const out: string[] = [];
    for (const c of this.commands) for (const ctx of c.contexts) for (const s of c.shortcuts) {
      const id = `${ctx}:${shortcutLabel(s, false).toLowerCase()}`;
      const other = seen.get(id);
      if (other) out.push(`${id} (${other}, ${c.id})`); else seen.set(id, c.id);
    }
    return out;
  }

  find(e: KeyboardEvent, context: CommandContext): Command | undefined {
    return this.commands.find((c) => c.run && c.contexts.includes(context) && c.shortcuts.some((s) => matches(s, e)));
  }

  /** Run the command bound to this key, if any. Returns whether the key was used. Keys are
   *  ignored while an input method is composing text. */
  handle(e: KeyboardEvent, context: CommandContext, explain: (message: string) => void): boolean {
    if (e.isComposing || e.keyCode === 229) return false;
    const c = this.find(e, context);
    if (!c) return false;
    const reason = c.unavailable?.();
    if (reason) explain(reason);
    else void c.run!();
    return true;
  }
}

/** Somewhere the palette goes: a sheet or a table. */
export interface PalettePlace { group: "Sheets" | "Tables"; icon: IconName; name: string; detail: string; run: () => void | Promise<void> }

/** What an empty search offers first. */
const SUGGESTED = ["app.getData", "data.filter", "data.summarize", "data.addColumn", "nav.goTo", "agent.connect"];
const ICONS: Record<string, IconName> = { "app.askSettings": "key",
  "app.getData": "upload", "app.sources": "database", "app.sql": "database", "app.agent": "plug", "app.ask": "comment", "agent.connect": "plug", "app.history": "clock", "app.compute": "cpu",
  "data.filter": "filter", "data.summarize": "sigma", "data.addColumn": "columnPlus", "nav.goTo": "target", "insert.chart": "chart", "select.chart": "chart", "functions.manage": "fx",
  "names.manage": "tag", "edit.undo": "undo", "edit.redo": "redo", "edit.copy": "copy", "edit.find": "search", "edit.replace": "search", "format.bold": "bold", "format.italic": "italic",
  "format.underline": "underline", "format.painter": "brush", "sheet.delete": "trash", "sheet.rename": "pencil",
};
const GROUP_ICONS: Record<string, IconName> = { Sheet: "sheet", Help: "help", Formulas: "fx", Workbook: "file", Format: "textColor", Edit: "pencil", Select: "table" };
/** Places shown before anything is typed. */
const FEW = 8;

interface PaletteRow { id: string; group: string; icon: IconName; name: string; detail: string; keys: string; reason: string | null; run: () => void | Promise<void> }

/** Search over every command, sheet and table; with nothing typed, what is wanted most often. */
export function commandPalette(registry: CommandRegistry, places: () => PalettePlace[] = () => []): () => void {
  const search = el("input", { type: "text", "aria-label": "Search commands", placeholder: "Search commands, sheets and tables", autocomplete: "off", spellcheck: "false",
    role: "combobox", "aria-expanded": "true", "aria-controls": "command-list", "aria-autocomplete": "list" });
  const list = el("div", { id: "command-list", role: "listbox", "aria-label": "Commands", class: "command-list" });
  const chosen = el("span", { class: "command-chosen" });
  const status = el("span", { role: "status", class: "sr-only" });
  const mac = isMac();
  const all = registry.list().filter((c) => c.run);
  const ofCommand = (c: Command, group: string): PaletteRow => ({ id: `command-${c.id.replace(/\W/g, "-")}`, group, icon: ICONS[c.id] ?? GROUP_ICONS[c.group] ?? "chevron", name: c.label, detail: "",
    keys: c.shortcuts[0] ? shortcutLabel(c.shortcuts[0], mac) : "", reason: c.unavailable?.() ?? null, run: () => c.run!() });
  const there = places().map((p, i): PaletteRow => ({ id: `command-place-${i}`, group: p.group, icon: p.icon, name: p.name, detail: p.detail, keys: "", reason: null, run: p.run }));
  let shown: PaletteRow[] = [];
  let active = 0;

  const rows = (): PaletteRow[] => {
    const q = search.value.trim().toLowerCase();
    if (!q) {
      const first = SUGGESTED.flatMap((id) => all.filter((c) => c.id === id));
      return [...first.map((c) => ofCommand(c, "Suggested")),
        ...["Sheets", "Tables"].flatMap((g) => there.filter((p) => p.group === g).slice(0, FEW)),
        ...all.filter((c) => !SUGGESTED.includes(c.id)).map((c) => ofCommand(c, c.group))];
    }
    // A name that starts with the words comes before one that only holds them.
    const rank = (name: string) => { const n = name.toLowerCase(); return n.startsWith(q) ? 0 : n.includes(` ${q}`) ? 1 : 2; };
    const by = <T>(items: T[], name: (x: T) => string) => items.map((x, i) => ({ x, i, r: rank(name(x)) })).sort((a, b) => a.r - b.r || a.i - b.i).map(({ x }) => x);
    return [...by(all.filter((c) => `${c.label} ${c.group}`.toLowerCase().includes(q)), (c) => c.label).map((c) => ofCommand(c, "Commands")),
      ...by(there.filter((p) => p.name.toLowerCase().includes(q)), (p) => p.name).slice(0, 40).sort((a, b) => a.group.localeCompare(b.group))];
  };
  const mark = () => {
    [...list.querySelectorAll<HTMLElement>(".command-item")].forEach((li, i) => {
      li.classList.toggle("active", i === active);
      li.setAttribute("aria-selected", String(i === active));
      if (i === active) li.scrollIntoView({ block: "nearest" });
    });
    if (!active) list.scrollTop = 0;
    const row = shown[active];
    if (row) search.setAttribute("aria-activedescendant", row.id); else search.removeAttribute("aria-activedescendant");
    chosen.textContent = row ? row.name : "";
    chosen.classList.toggle("off", !!row?.reason);
  };
  const render = () => {
    shown = rows();
    active = Math.min(active, Math.max(0, shown.length - 1));
    const groups = [...new Set(shown.map((r) => r.group))];
    // The rows stand in the order of their groups.
    shown = groups.flatMap((g) => shown.filter((r) => r.group === g));
    let i = 0;
    list.replaceChildren(...groups.map((g, n) => el("div", { role: "group", "aria-labelledby": `command-group-${n}` },
      el("div", { class: "command-group", id: `command-group-${n}` }, g),
      ...shown.filter((r) => r.group === g).map((r) => {
        const at = i++;
        return el("div", { id: r.id, role: "option", "aria-disabled": r.reason ? "true" : "false", class: "command-item",
          onmousedown: (e: MouseEvent) => e.preventDefault(), onmousemove: () => { if (active !== at) { active = at; hover(); } }, onclick: () => { active = at; void runActive(); } },
          icon(r.icon), el("span", { class: "command-name" }, r.name), r.detail ? el("span", { class: "command-detail" }, `· ${r.detail}`) : null,
          r.reason ? el("span", { class: "command-reason" }, r.reason) : r.keys ? el("kbd", {}, r.keys) : null);
      }))));
    if (!shown.length) list.replaceChildren(el("p", { class: "command-none" }, `Nothing is called “${search.value.trim()}”.`));
    status.textContent = search.value.trim() ? `${shown.length} result${shown.length === 1 ? "" : "s"}` : "";
    mark();
  };
  /** The pointer moved to another row: mark it without scrolling the list under the pointer. */
  const hover = () => { const top = list.scrollTop; mark(); list.scrollTop = top; };
  const runActive = async () => {
    const row = shown[active];
    if (!row) return;
    if (row.reason) { status.textContent = row.reason; mark(); return; }
    modal.close();
    await row.run();
  };
  search.addEventListener("input", () => { active = 0; render(); });
  search.addEventListener("keydown", (e) => {
    if (e.isComposing) return;
    if (e.key === "ArrowDown") { e.preventDefault(); active = Math.min(shown.length - 1, active + 1); mark(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); active = Math.max(0, active - 1); mark(); }
    else if (e.key === "Enter") { e.preventDefault(); void runActive(); }
  });
  const key = (...keys: string[]) => keys.map((k) => el("kbd", {}, k));
  const panel = el("section", { class: "dialog command-palette" }, el("h2", {}, "Commands"),
    el("div", { class: "command-find" }, icon("search"), search), list,
    el("div", { class: "command-foot" }, chosen, el("span", { class: "command-keys", "aria-hidden": "true" }, ...key("↑", "↓"), "move", ...key("↵"), "run", ...key("esc"), "close")), status);
  const modal = openModal(panel, () => modal.close());
  render();
  search.focus();
  return () => modal.close();
}

/** Every shortcut, by group, with its context and known conflicts. */
export function shortcutHelp(registry: CommandRegistry): () => void {
  const groups = new Map<string, Command[]>();
  for (const c of registry.list()) groups.set(c.group, [...groups.get(c.group) ?? [], c]);
  const panel = el("section", { class: "dialog shortcut-help" }, el("h2", {}, "Keyboard shortcuts"),
    el("p", { class: "muted" }, "Shortcuts work while the grid has focus; editor keys work while editing a cell or the formula bar. Every command is also in the command palette."),
    ...[...groups].map(([group, cmds]) => el("table", { class: "shortcut-table" }, el("caption", {}, group),
      el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Command"), el("th", { scope: "col" }, "Keys"), el("th", { scope: "col" }, "Notes"))),
      el("tbody", {}, ...cmds.map((c) => el("tr", {}, el("th", { scope: "row" }, c.label),
        el("td", {}, c.shortcuts.length ? c.shortcuts.map((s) => shortcutLabel(s)).join(" or ") : "Command palette"),
        el("td", {}, [c.contexts.includes("editor") && !c.contexts.includes("grid") ? "While editing" : "", c.note ?? ""].filter(Boolean).join(". "))))))),
    el("div", { class: "dialog-actions" }, el("button", { class: "btn", onclick: () => modal.close() }, "Close")));
  const modal = openModal(panel, () => modal.close());
  panel.querySelector<HTMLButtonElement>("button")?.focus();
  return () => modal.close();
}
