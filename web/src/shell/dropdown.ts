// Toolbar dropdowns: a button that opens a menu (ui.ts showMenu, with its keyboard handling),
// or a swatch picker for colours. They replace the browser's own selects and colour inputs in
// the shell, so every control has the same height, icons and surface.

import { icon, type IconName } from "../icons";
import { carriedOut, closeMenu, el, showMenu, type MenuItem } from "../ui";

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

let choices = 0;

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
    showMenu(items, r.left, r.bottom + 4, { label: button.getAttribute("aria-label") ?? undefined, above: r.top - 4, onClose: () => { button.removeAttribute("aria-controls"); closed(); }, listbox: true, minWidth: r.width });
    const list = [...document.querySelectorAll<HTMLElement>(".menu[role=listbox]")].at(-1);
    if (list) { list.id ||= `choices-${++choices}`; button.setAttribute("aria-controls", list.id); }
  });
  Object.defineProperty(button, "value", { get: () => model.value, set: (v: string) => { model.value = v; show(); } });
  show();
  return Object.assign(button, { setOptions: (...next: HTMLOptionElement[]) => { model.replaceChildren(...next); show(); } });
}

/** Neutrals first, then one strong and one light row: readable as text and as fills. Purple, pink
 *  and orange are left out on purpose; "More colors…" still gives any of them. */
export const SWATCHES: [string, string][] = [
  ["Black", "#111315"], ["Dark gray", "#5C6268"], ["Gray", "#9AA1A9"], ["Light gray", "#D5D9DE"], ["Pale gray", "#F1F2F4"], ["White", "#FFFFFF"],
  ["Green", "#047857"], ["Blue", "#2563EB"], ["Teal", "#0E7490"], ["Slate", "#33475B"], ["Red", "#C2362B"], ["Yellow", "#F7D917"],
  ["Light green", "#D5EFE4"], ["Light blue", "#DCE8FD"], ["Light teal", "#D3EEF3"], ["Light slate", "#DDE4EC"], ["Light red", "#FBDDD9"], ["Light yellow", "#FBF3C4"],
];

/** What people call a colour: its name in the picker, else the nearest plain word for its hue
 *  and lightness. */
export function colorName(color: string): string {
  const code = color.toUpperCase(), own = SWATCHES.find(([, c]) => c === code);
  if (own) return own[0];
  const rgb = /^#([0-9A-F]{2})([0-9A-F]{2})([0-9A-F]{2})$/.exec(code)?.slice(1).map((x) => parseInt(x, 16) / 255);
  if (!rgb) return code;
  const [r, g, b] = rgb, high = Math.max(r, g, b), low = Math.min(r, g, b), light = (high + low) / 2, spread = high - low;
  if (spread < 0.05) return light > 0.98 ? "White" : light > 0.75 ? "Light gray" : light > 0.4 ? "Gray" : light > 0.12 ? "Dark gray" : "Black";
  const turn = 60 * (high === r ? ((g - b) / spread + 6) % 6 : high === g ? (b - r) / spread + 2 : (r - g) / spread + 4);
  const hue = turn < 14 || turn >= 345 ? "red" : turn < 42 ? "orange" : turn < 68 ? "yellow" : turn < 165 ? "green" : turn < 200 ? "teal" : turn < 252 ? "blue" : turn < 295 ? "purple" : "pink";
  const said = light > 0.8 ? `Light ${hue}` : light < 0.28 ? `Dark ${hue}` : hue;
  return said[0].toUpperCase() + said.slice(1);
}
const COLUMNS = 6;

interface SwatchOptions {
  label: string;
  icon: IconName;
  /** What choosing no colour is called ("Automatic", "No fill"); left out, one has to be chosen. */
  none?: string;
  current: () => string | undefined;
  /** `""` removes the colour. */
  pick: (color: string) => void;
  /** Colours to offer in place of the usual ones; `shown` is how the swatch is painted. */
  colors?: { label: string; value: string; shown: string }[];
}

/** Open a grid of swatches under `anchor`. */
export const swatchPopup = (anchor: HTMLButtonElement, o: Omit<SwatchOptions, "icon">): void => swatchPopover(anchor, o, () => {});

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
  const show = () => { chip.style.background = value; text.textContent = colorName(value); button.title = value; button.setAttribute("aria-label", `${o.label}: ${colorName(value)}`); };
  toggles(button, (closed) => swatchPopover(button, { label: o.label, current: () => value, pick: (c) => { value = c; show(); button.dispatchEvent(new Event("change", { bubbles: true })); } }, closed));
  Object.defineProperty(button, "value", { get: () => value, set: (v: string) => { value = v; show(); } });
  show();
  return button as SwatchField;
}

function swatchPopover(anchor: HTMLButtonElement, o: Omit<SwatchOptions, "icon">, closed: () => void): void {
  closeMenu();
  const now = o.current()?.toUpperCase();
  const choose = (color: string) => { close(true); o.pick(color); carriedOut(anchor); };
  const cells = (o.colors?.map((c) => [c.label, c.value, c.shown]) ?? SWATCHES).map(([name, color, shown = color]) => el("button", { class: "swatch", type: "button", "aria-label": name, title: name,
    "aria-pressed": color.toUpperCase() === now ? "true" : "false", style: `--swatch:${shown}`, onclick: () => choose(color) }));
  const none = o.none === undefined ? null : el("button", { class: "menu-item swatch-none", type: "button", onclick: () => choose("") }, el("span", {}, o.none));
  // The system's own picker, for any other colour.
  const custom = el("input", { type: "color", class: "swatch-input", tabindex: "-1", "aria-hidden": "true", value: /^#[0-9A-F]{6}$/.test(now ?? "") ? now!.toLowerCase() : "#047857" });
  custom.addEventListener("change", () => choose(custom.value.toUpperCase()));
  const more = el("button", { class: "menu-item", type: "button", onclick: () => custom.click() }, el("span", {}, "More colors…"));
  const box = el("div", { class: "menu swatches", role: "dialog", "aria-label": o.label }, none,
    el("div", { class: "swatch-grid", role: "group", "aria-label": "Colors" }, ...cells), el("div", { class: "swatch-more" }, more, custom));

  // Escape closes the colors and nothing under them, wherever the focus is.
  const esc = (e: KeyboardEvent) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(true); } };
  const outside = (e: Event) => { if (!box.contains(e.target as Node)) close(false); };
  const close = (refocus: boolean) => {
    if (!box.isConnected) return;
    box.remove();
    document.removeEventListener("mousedown", outside, true);
    document.removeEventListener("keydown", esc, true);
    anchor.setAttribute("aria-expanded", "false");
    closed();
    if (refocus && anchor.isConnected) anchor.focus();
  };
  box.addEventListener("keydown", (e) => {
    if (e.key === "Tab") { e.preventDefault(); e.stopPropagation(); close(true); return; }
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
  // Over a dialog it belongs to that dialog, as a menu does.
  (anchor.closest(".backdrop") ?? document.body).append(box);
  const r = anchor.getBoundingClientRect(), b = box.getBoundingClientRect();
  box.style.left = `${Math.max(8, Math.min(r.left, innerWidth - b.width - 8))}px`;
  box.style.top = `${Math.max(8, Math.min(r.bottom + 4, innerHeight - b.height - 8))}px`;
  document.addEventListener("mousedown", outside, true);
  document.addEventListener("keydown", esc, true);
  anchor.setAttribute("aria-expanded", "true");
  (cells.find((c) => c.getAttribute("aria-pressed") === "true") ?? none ?? cells[0]).focus({ preventScroll: true });
}
