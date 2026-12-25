/**
 * The workbook's single command and shortcut registry. Menus, the command palette, the
 * shortcut help and grid key handling all read it, so a key is bound in one place with its
 * context and enabled state. Keys the browser or OS keeps (new tab, close tab, Spotlight,
 * input-source switching) are never bound; see docs/KEYBOARD.md.
 */
import { icon, type IconName } from "./icons";
import { el, intoPanel, openModal } from "./ui";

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
  /** Other words and phrases people type for it, with commas between: search finds them, nobody sees them. */
  words?: string;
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

/** Where keys that print something else with Shift or Option are. */
const CODES: Record<string, string> = { "/": "Slash", "=": "Equal", "-": "Minus", ";": "Semicolon" };

export function matches(s: Shortcut, e: KeyboardEvent): boolean {
  const mod = e.metaKey || e.ctrlKey;
  // `ctrl` shortcuts need the Control key; `mod` ones accept Cmd or Ctrl.
  if (s.ctrl ? !e.ctrlKey || e.metaKey : !!s.mod !== mod) return false;
  if (!!s.shift !== e.shiftKey || !!s.alt !== e.altKey) return false;
  const want = s.key.length === 1 ? s.key.toLowerCase() : s.key;
  if (eventLetter(e) === want) return true;
  // Shift changes some printed characters (Shift+/ is ?), and Option on a Mac most of them;
  // compare the key itself too. Not with AltGr, which types characters.
  const code = s.key === "/" || s.shift || s.alt ? CODES[s.key] ?? (s.alt && /^[a-z]$/.test(want) ? `Key${want.toUpperCase()}` : "") : "";
  return !!code && e.code === code && !e.getModifierState("AltGraph");
}

export class CommandRegistry {
  private commands: Command[] = [];
  /** How a reason reads to this person. */
  say: (reason: string) => string = (reason) => reason;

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
    if (reason) explain(this.say(reason));
    else void c.run!();
    return true;
  }
}

/** Somewhere the palette goes: a sheet or a table. */
export interface PalettePlace { group: "Sheets" | "Tables"; icon: IconName; name: string; detail: string; run: () => void | Promise<void> }

/** How well a command answers what was typed; null when it does not. Every word typed must start
 *  a word of the command's name, its group or its hidden words. Its name counts most. */
export function commandRank(c: Pick<Command, "label" | "group" | "words">, typed: string): number | null {
  const split = (s: string) => s.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  const words = split(typed), q = words.join(" "), name = split(c.label), plain = name.join(" ");
  if (!words.length) return null;
  const all = (of: string[]) => words.every((w) => of.some((x) => x.startsWith(w)));
  if (plain.startsWith(q)) return 0;
  if (` ${plain}`.includes(` ${q}`)) return 1;
  if (all(name)) return 2;
  const said = (c.words ?? "").split(",").map((p) => split(p));
  if (said.some((p) => p.join(" ").startsWith(q))) return 3;
  if (all([...name, ...split(c.group), ...said.flat()])) return 4;
  // "open sql", "how to freeze a row": the words around the thing are not part of its name.
  const thing = words.filter((w) => !AROUND.has(w));
  return thing.length && thing.length < words.length && commandRank(c, thing.join(" ")) !== null ? 5 : null;
}
const AROUND = new Set(["open", "show", "go", "how", "do", "i", "to", "the", "a", "an", "my", "of", "in", "with"]);

/** What an empty search offers first. */
const SUGGESTED = ["app.getData", "data.filter", "data.summarize", "data.addColumn", "nav.goTo", "agent.connect"];
const ICONS: Record<string, IconName> = { "app.askSettings": "key",
  "app.getData": "upload", "app.sources": "database", "app.sql": "database", "app.agent": "plug", "app.ask": "comment", "agent.connect": "plug", "app.history": "clock", "app.compute": "cpu",
  "insert.pivot": "pivot", "insert.comment": "comment", "view.comments": "comment", "file.xlsx": "export", "file.ods": "export", "file.csv": "export", "data.sort": "sort", "data.refreshAll": "refresh", "formulas.sum": "sigma",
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
  // Beside the list, not in it: a list holds only what can be chosen.
  const none = el("p", { class: "command-none", hidden: true });
  const chosen = el("span", { class: "command-chosen" });
  const status = el("span", { role: "status", class: "sr-only" });
  const mac = isMac();
  const all = registry.list().filter((c) => c.run);
  const why = (c: Command) => { const reason = c.unavailable?.(); return reason ? registry.say(reason) : null; };
  const ofCommand = (c: Command, group: string): PaletteRow => ({ id: `command-${c.id.replace(/\W/g, "-")}`, group, icon: ICONS[c.id] ?? GROUP_ICONS[c.group] ?? "chevron", name: c.label, detail: "",
    keys: c.shortcuts[0] ? shortcutLabel(c.shortcuts[0], mac) : "", reason: why(c), run: () => c.run!() });
  const there = places().map((p, i): PaletteRow => ({ id: `command-place-${i}`, group: p.group, icon: p.icon, name: p.name, detail: p.detail, keys: "", reason: null, run: p.run }));
  let shown: PaletteRow[] = [];
  let active = 0;

  const rows = (): PaletteRow[] => {
    const q = search.value.trim().toLowerCase();
    if (!q) {
      // What cannot run now is not worth suggesting; it stays in its group, with the reason.
      const first = SUGGESTED.flatMap((id) => all.filter((c) => c.id === id && !c.unavailable?.()));
      return [...first.map((c) => ofCommand(c, "Suggested")),
        ...["Sheets", "Tables"].flatMap((g) => there.filter((p) => p.group === g).slice(0, FEW)),
        ...all.filter((c) => !first.includes(c)).map((c) => ofCommand(c, c.group))];
    }
    // A name that starts with the words comes before one that only holds them.
    const rank = (name: string) => { const n = name.toLowerCase(); return n.startsWith(q) ? 0 : n.includes(` ${q}`) ? 1 : 2; };
    const by = <T>(items: T[], name: (x: T) => string) => items.map((x, i) => ({ x, i, r: rank(name(x)) })).sort((a, b) => a.r - b.r || a.i - b.i).map(({ x }) => x);
    const found = all.map((c, i) => ({ c, i, r: commandRank(c, q) })).filter((x) => x.r !== null).sort((a, b) => a.r! - b.r! || a.i - b.i);
    return [...found.map(({ c }) => ofCommand(c, "Commands")),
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
    // The marked row says its name itself; here stands only why it cannot run.
    chosen.textContent = row?.reason ? `Not now: ${row.reason}` : "";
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
    list.hidden = !shown.length;
    none.hidden = !!shown.length;
    none.textContent = shown.length ? "" : `No command, sheet or table matches “${search.value.trim()}”. Try another word for it.`;
    status.textContent = !shown.length ? none.textContent : search.value.trim() ? `${shown.length} result${shown.length === 1 ? "" : "s"}` : "";
    mark();
  };
  /** The pointer moved to another row: mark it without scrolling the list under the pointer. */
  const hover = () => { const top = list.scrollTop; mark(); list.scrollTop = top; };
  const runActive = async () => {
    const row = shown[active];
    if (!row) return;
    if (row.reason) { status.textContent = row.reason; mark(); return; }
    modal.close();
    let done: void | Promise<void> = undefined;
    intoPanel(() => { done = row.run(); });
    await done;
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
    el("div", { class: "command-find" }, icon("search"), search), list, none,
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
