// Toolbar dropdowns: a button that opens a menu (ui.ts showMenu, with its keyboard handling),
// or a swatch picker for colours. They replace the browser's own selects and colour inputs in
// the shell, so every control has the same height, icons and surface.

import { icon, type IconName } from "../icons";
import { closeMenu, el, showMenu, type MenuItem } from "../ui";

interface DropdownOptions {
  /** The control's name; a value button is named "label: value". */
  label: string;
  items: () => MenuItem[];
  /** An icon button; without it the button shows its value (`setValue`). */
  icon?: IconName;
  title?: string;
  class?: string;
}

export type Dropdown = HTMLButtonElement & { setValue(text: string): void; setIcon(name: IconName): void };

export function dropdown(o: DropdownOptions): Dropdown {
  const face = el("span", { class: o.icon ? "dd-icon" : "dd-value" }, o.icon ? icon(o.icon) : null);
  const button = el("button", { class: `dd${o.icon ? " dd-with-icon" : ""}${o.class ? ` ${o.class}` : ""}`, type: "button",
    "aria-label": o.label, title: o.title ?? o.label, "data-title": o.title ?? o.label, "aria-haspopup": "menu", "aria-expanded": "false" },
    face, icon("chevron", 12));
  toggles(button, (closed) => {
    const r = button.getBoundingClientRect();
    showMenu(o.items(), r.left, r.bottom + 4, { label: o.label, above: r.top - 4, onClose: closed });
  });
  return Object.assign(button, {
    setValue: (text: string) => { face.textContent = text; button.setAttribute("aria-label", `${o.label}: ${text}`); },
    setIcon: (name: IconName) => { face.replaceChildren(icon(name)); },
  });
}

/** Clicking `button` runs `open`; clicking it again while open only closes (an outside press
 *  already closed the surface by the time the click arrives). The arrow keys open it too. */
function toggles(button: HTMLButtonElement, open: (closed: () => void) => void): void {
  let pressedOpen = false;
  const run = () => {
    open(() => button.setAttribute("aria-expanded", "false"));
    button.setAttribute("aria-expanded", "true");
  };
  button.addEventListener("pointerdown", () => { pressedOpen = button.getAttribute("aria-expanded") === "true"; });
  button.addEventListener("click", () => { const was = pressedOpen; pressedOpen = false; if (!was) run(); });
  button.addEventListener("keydown", (e) => { if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); run(); } });
}

export type Select = HTMLButtonElement & { setOptions(...options: HTMLOptionElement[]): void };

/** A form control that chooses one of `options`, used like the browser's own select: `value`,
 *  `disabled`, and `input` and `change` events when the user picks. Its accessible name stays the
 *  label it is given; the chosen option is its value. */
export function selectBox(attrs: Record<string, any>, ...options: (HTMLOptionElement | null)[]): Select {
  // A select that is never shown keeps the options and which one is chosen.
  const model = el("select", {}, ...options);
  const face = el("span", { class: "dd-value" });
  const button = el("button", { ...attrs, class: `select${attrs.class ? ` ${attrs.class}` : ""}`, type: "button", role: "combobox",
    "aria-haspopup": "listbox", "aria-expanded": "false" }, face, icon("chevron", 12));
  const show = () => { face.textContent = model.selectedOptions[0]?.text ?? ""; };
  const pick = (index: number) => {
    if (index === model.selectedIndex) return;
    model.selectedIndex = index;
    show();
    for (const type of ["input", "change"]) button.dispatchEvent(new Event(type, { bubbles: true }));
  };
  toggles(button, (closed) => {
    button.focus({ preventScroll: true });
    const r = button.getBoundingClientRect();
    const items = [...model.options].map((o, i): MenuItem => ({ label: o.text, checked: o.selected, disabled: o.disabled, action: () => pick(i) }));
    showMenu(items, r.left, r.bottom + 4, { label: button.getAttribute("aria-label") ?? undefined, above: r.top - 4, onClose: closed, listbox: true, minWidth: r.width });
  });
  Object.defineProperty(button, "value", { get: () => model.value, set: (v: string) => { model.value = v; show(); } });
  show();
  return Object.assign(button, { setOptions: (...next: HTMLOptionElement[]) => { model.replaceChildren(...next); show(); } });
}

/** Neutrals first, then one strong and one light row: readable as text and as fills. */
const SWATCHES: [string, string][] = [
  ["Black", "#111315"], ["Dark gray", "#5C6268"], ["Gray", "#9AA1A9"], ["Light gray", "#D5D9DE"], ["Pale gray", "#F1F2F4"], ["White", "#FFFFFF"],
  ["Green", "#047857"], ["Blue", "#2563EB"], ["Teal", "#0E7490"], ["Purple", "#7C3AED"], ["Red", "#C2362B"], ["Pink", "#BE185D"],
  ["Light green", "#D5EFE4"], ["Light blue", "#DCE8FD"], ["Light teal", "#D3EEF3"], ["Light purple", "#E9E0FC"], ["Light red", "#FBDDD9"], ["Light pink", "#F9DCE9"],
];
const COLUMNS = 6;

interface SwatchOptions {
  label: string;
  icon: IconName;
  /** What choosing no colour is called ("Automatic", "No fill"); left out, one has to be chosen. */
  none?: string;
  current: () => string | undefined;
  /** `""` removes the colour. */
  pick: (color: string) => void;
}

export type SwatchButton = HTMLButtonElement & { setColor(color: string | undefined): void };

/** An icon button with a colour bar that opens a grid of swatches. */
export function swatchButton(o: SwatchOptions): SwatchButton {
  const bar = el("span", { class: "dd-bar", "aria-hidden": "true" });
  const button = el("button", { class: "tool dd-color", type: "button", "aria-label": o.label, title: o.label,
    "aria-haspopup": "dialog", "aria-expanded": "false" }, icon(o.icon), bar);
  toggles(button, (closed) => swatchPopover(button, o, closed));
  return Object.assign(button, {
    setColor: (color: string | undefined) => { bar.style.background = color ?? ""; bar.classList.toggle("dd-bar-none", !color); },
  });
}

export type SwatchField = HTMLButtonElement & { value: string };

/** A form control for a colour that is always set: `value` (#RRGGBB) and a `change` event. */
export function swatchField(o: { label: string; color: string }): SwatchField {
  let value = o.color;
  const chip = el("span", { class: "swatch-chip", "aria-hidden": "true" }), text = el("span", { class: "swatch-code" });
  const button = el("button", { class: "swatch-field", type: "button", "aria-haspopup": "dialog", "aria-expanded": "false" }, chip, text, icon("chevron", 12));
  const show = () => { chip.style.background = value; text.textContent = value; button.setAttribute("aria-label", `${o.label}: ${value}`); };
  toggles(button, (closed) => swatchPopover(button, { label: o.label, current: () => value, pick: (c) => { value = c; show(); button.dispatchEvent(new Event("change", { bubbles: true })); } }, closed));
  Object.defineProperty(button, "value", { get: () => value, set: (v: string) => { value = v; show(); } });
  show();
  return button as SwatchField;
}

function swatchPopover(anchor: HTMLButtonElement, o: Omit<SwatchOptions, "icon">, closed: () => void): void {
  closeMenu();
  const now = o.current()?.toUpperCase();
  const choose = (color: string) => { close(true); o.pick(color); };
  const cells = SWATCHES.map(([name, color]) => el("button", { class: "swatch", type: "button", "aria-label": name, title: name,
    "aria-pressed": color === now ? "true" : "false", style: `--swatch:${color}`, onclick: () => choose(color) }));
  const none = o.none === undefined ? null : el("button", { class: "menu-item swatch-none", type: "button", onclick: () => choose("") }, el("span", {}, o.none));
  // The system's own picker, for any other colour.
  const custom = el("input", { type: "color", class: "swatch-input", tabindex: "-1", "aria-hidden": "true", value: /^#[0-9A-F]{6}$/.test(now ?? "") ? now!.toLowerCase() : "#047857" });
  custom.addEventListener("change", () => choose(custom.value.toUpperCase()));
  const more = el("button", { class: "menu-item", type: "button", onclick: () => custom.click() }, el("span", {}, "More colors…"));
  const box = el("div", { class: "menu swatches", role: "dialog", "aria-label": o.label }, none,
    el("div", { class: "swatch-grid", role: "group", "aria-label": "Colors" }, ...cells), el("div", { class: "swatch-more" }, more, custom));

  const outside = (e: Event) => { if (!box.contains(e.target as Node)) close(false); };
  const close = (refocus: boolean) => {
    if (!box.isConnected) return;
    box.remove();
    document.removeEventListener("mousedown", outside, true);
    closed();
    if (refocus && anchor.isConnected) anchor.focus();
  };
  box.addEventListener("keydown", (e) => {
    if (e.key === "Escape" || e.key === "Tab") { e.preventDefault(); e.stopPropagation(); close(true); return; }
    // One column of rows: "none", the grid, "more".
    const all: HTMLElement[] = [...(none ? [none] : []), ...cells, more];
    const first = none ? 1 : 0;
    const i = all.indexOf(document.activeElement as HTMLElement);
    const inGrid = i >= first && i < first + cells.length;
    const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1
      : e.key === "ArrowDown" ? (inGrid ? COLUMNS : 1) : e.key === "ArrowUp" ? (inGrid ? -COLUMNS : -1) : 0;
    if (!step) return;
    e.preventDefault();
    all[Math.max(0, Math.min(all.length - 1, i + step))].focus();
  });
  document.body.append(box);
  const r = anchor.getBoundingClientRect(), b = box.getBoundingClientRect();
  box.style.left = `${Math.max(8, Math.min(r.left, innerWidth - b.width - 8))}px`;
  box.style.top = `${Math.max(8, Math.min(r.bottom + 4, innerHeight - b.height - 8))}px`;
  document.addEventListener("mousedown", outside, true);
  (cells.find((c) => c.getAttribute("aria-pressed") === "true") ?? none ?? cells[0]).focus({ preventScroll: true });
}
