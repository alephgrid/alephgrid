// The bottom row: the sheet tabs on the left, the status of the selection, the open item and
// the zoom on the right.

import { icon } from "../icons";
import { el } from "../ui";
import { dropdown, type Dropdown } from "./dropdown";

interface StatusbarParts {
  add: (e: MouseEvent) => void;
  list: (anchor: HTMLElement) => void;
  tabs: HTMLElement;
  /** Selection statistics, source, row count: shown in this order. */
  status: HTMLElement[];
  zoom: HTMLElement;
}

export function statusbar(p: StatusbarParts): HTMLElement {
  return el("footer", { class: "footer" },
    el("button", { class: "tab-add", type: "button", title: "New sheet", "aria-label": "New sheet", "aria-haspopup": "menu", onclick: p.add }, icon("plus")),
    el("button", { class: "tab-add", type: "button", title: "All sheets", "aria-label": "All sheets", "aria-haspopup": "dialog",
      "aria-expanded": "false", onclick: (e: MouseEvent) => p.list(e.currentTarget as HTMLElement) }, icon("list")),
    p.tabs,
    el("div", { class: "spacer" }),
    ...p.status,
    p.zoom);
}

const LEVELS = [0.5, 0.75, 0.9, 1, 1.25, 1.5, 2];
const percent = (z: number) => `${Math.round(z * 100)}%`;

export type ZoomControl = Dropdown & { sync(): void };

export function zoomControl(get: () => number, set: (z: number) => void): ZoomControl {
  const button = dropdown({ label: "Zoom", class: "zoom", items: () => LEVELS.map((z) => ({ label: percent(z), checked: percent(z) === percent(get()), action: () => set(z) })) });
  return Object.assign(button, { sync: () => button.setValue(percent(get())) });
}
