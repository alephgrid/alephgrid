// The one toolbar row under the title row: its buttons and dividers.

import { icon, type IconName } from "../icons";
import { el } from "../ui";

interface ToolOptions {
  /** Text beside the icon. `optional` text hides when the row is short of room. */
  text?: string;
  optional?: boolean;
  title?: string;
  menu?: boolean;
  class?: string;
}

/** A toolbar button: icon, optional text, its accessible name and tooltip. */
export function tool(name: IconName, label: string, run: (e: MouseEvent) => void, o: ToolOptions = {}): HTMLButtonElement {
  return el("button", {
    class: `tool${o.text ? " tool-text" : ""}${o.optional ? " tool-optional" : ""}${o.class ? ` ${o.class}` : ""}`, type: "button",
    "aria-label": o.text ?? label, title: o.title ?? label, "data-title": o.title ?? label,
    "aria-haspopup": o.menu ? "menu" : false, onclick: run,
  }, icon(name), o.text ? el("span", {}, o.text) : null, o.menu ? icon("chevron", 12) : null);
}

/** Marks a tool that waits behind "More tools" before any other leaves the row. */
export function extra<T extends HTMLElement>(tool: T): T {
  tool.dataset.extra = "";
  return tool;
}

const shownTools = (bar: HTMLElement) => [...bar.querySelectorAll<HTMLButtonElement>("button")].filter((b) => b.getClientRects().length > 0);

/** One Tab stop for the whole row; the arrow keys, Home and End move along it. */
export function rovingTools(bar: HTMLElement): { sync(): void } {
  let at: HTMLElement | null = null;
  const sync = () => {
    const all = shownTools(bar);
    if (!at || !all.includes(at as HTMLButtonElement)) at = all[0] ?? null;
    for (const b of all) b.tabIndex = b === at ? 0 : -1;
  };
  bar.addEventListener("focusin", (e) => { const b = (e.target as Element).closest("button"); if (b) { at = b; sync(); } });
  bar.addEventListener("keydown", (e) => {
    if (e.altKey || e.ctrlKey || e.metaKey || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
    const all = shownTools(bar), i = all.indexOf(document.activeElement as HTMLButtonElement);
    if (i < 0) return;
    e.preventDefault();
    e.stopPropagation();
    all[e.key === "Home" ? 0 : e.key === "End" ? all.length - 1 : (i + (e.key === "ArrowRight" ? 1 : -1) + all.length) % all.length].focus();
  });
  return { sync };
}

export const divider = (): HTMLElement => el("span", { class: "tool-sep", "aria-hidden": "true" });
