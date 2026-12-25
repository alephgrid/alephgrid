// The title row: the mark, the workbook's name and save state, the menus, and on the right the
// command search, the agent button, sharing and the theme.

import { agentsDialog } from "../agents";
import { api } from "../api";
import { features } from "../features";
import { connectPopover, type ConnectOptions } from "./connect";
import { brandMark, icon } from "../icons";
import { el, toast, toastError } from "../ui";

interface TitlebarParts {
  home: () => void;
  commands: () => void;
  title: HTMLElement;
  status: HTMLElement[];
  menubar: HTMLElement;
  /** Buttons at the right end, in order. */
  actions: HTMLElement[];
}

export function titlebar(p: TitlebarParts): HTMLElement {
  return el("header", { class: "appbar" },
    el("button", { class: "brand", type: "button", onclick: p.home, title: "All workbooks", "aria-label": "Alephgrid — all workbooks" }, brandMark(20)),
    el("div", { class: "appbar-name" }, p.title, ...p.status),
    p.menubar,
    el("div", { class: "spacer" }),
    el("button", { class: "command-search", type: "button", title: "Search all commands (⇧⌘K)", "aria-keyshortcuts": "Meta+Shift+K Control+Shift+K", onclick: p.commands },
      icon("search"), el("span", { class: "command-search-label" }, "Search commands"), el("kbd", { "aria-hidden": "true" }, "⇧⌘K")),
    ...p.actions);
}

/** Connect an agent, from `button`: a small popover with what to paste into it; with Review on,
 *  the space's agent connections with their limits and proposals. */
export function connectAgent(button: HTMLButtonElement, space: string, o: ConnectOptions): void {
  if (features().review) void reviewedAgents(space); else connectPopover(button, space, o);
}

async function reviewedAgents(id: string): Promise<void> {
  try {
    const [spaces, all] = await Promise.all([api.spaces(), api.list()]);
    const space = spaces.find((s) => s.id === id);
    if (space?.role !== "owner") { toast("Only an owner of this space can connect agents"); return; }
    agentsDialog(space, all.filter((w) => w.space === id).map((w) => ({ id: w.id, name: w.name })));
  } catch (e) { toastError(e); }
}
