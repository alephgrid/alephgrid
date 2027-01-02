// Tiny DOM helpers: element builder, toasts, popup menus and form dialogs.

import { icon, type IconName } from "./icons";
import { selectBox, type Select } from "./shell/dropdown";

type Child = Node | string | null | undefined | false;

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs: Record<string, any> = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith("on") && typeof v === "function") node.addEventListener(k.slice(2), v);
    else if (k === "class") node.className = v;
    else if (k === "style" && typeof v === "object") Object.assign(node.style, v);
    else if (k in node && typeof v !== "string") (node as any)[k] = v;
    else node.setAttribute(k, v === true ? "" : String(v));
  }
  for (const c of children) if (c !== null && c !== undefined && c !== false) node.append(c);
  return node;
}

let toastHost: HTMLElement | null = null;

/** A pointer drag that started with `e` on `target`: the pointer is captured, `move` sees
 *  each move and `up` the release, and both listeners go away on release. */
export function pointerDrag(target: HTMLElement, e: PointerEvent, move: (m: PointerEvent) => void, up?: (u: PointerEvent) => void): void {
  e.preventDefault();
  target.setPointerCapture(e.pointerId);
  const end = (u: PointerEvent) => {
    target.removeEventListener("pointermove", move);
    target.removeEventListener("pointerup", end);
    up?.(u);
  };
  target.addEventListener("pointermove", move);
  target.addEventListener("pointerup", end);
}

/**
 * Show an error's message as an error toast. U.11a: a toast is never the only place an error
 * shows. When the error belongs to a panel, pane or dialog, `near` is an element inside it: the
 * message also goes into the alert line of the nearest `[data-errors]` host (made at its end on
 * first use; re-rendering the host's content, or `clearError`, removes it).
 */
/** A message as a sentence: a capital, unless it begins with a name somebody gave, and a stop. */
export function sentence(text: string): string {
  const s = text.trim(), first = /^(an?|all|any|at|choose|for|in|it|no|nothing|only|open|sheet names|some|the|there|these|this|to|type|you|your)\b/.test(s) ? s[0].toUpperCase() + s.slice(1) : s;
  return /[\p{L}\p{N})”"\]!]$/u.test(first) && !first.endsWith("!") && /\s/.test(first) ? `${first}.` : first;
}

/** The same after a colon, where only a name keeps its capital. */
export function clause(text: string): string {
  const s = sentence(text);
  return /^(An?|All|Any|At|Choose|For|In|It|No|Nothing|Only|Open|Ordinary|Rows|Some|The|There|These|This|To|Type|You|Your)\b/.test(s) ? s[0].toLowerCase() + s.slice(1) : s;
}

export function toastError(e: unknown, near?: Element | null): void {
  const message = sentence(e instanceof Error ? e.message : String(e));
  toast(message, "error");
  const host = near?.closest<HTMLElement>("[data-errors]");
  if (!host) return;
  let line = host.querySelector<HTMLElement>(":scope > .inline-error");
  if (!line) host.append(line = el("p", { class: "dialog-error inline-error", role: "alert" }));
  line.textContent = message;
}

/** Clear the alert line `toastError(e, near)` filled. */
export function clearError(near: Element | null | undefined): void {
  const line = near?.closest<HTMLElement>("[data-errors]")?.querySelector<HTMLElement>(":scope > .inline-error");
  if (line) line.textContent = "";
}

/**
 * U.11a: run `work` as a form's check (`formDialog`'s `validate`): null when it was done, or the
 * server's refusal, which the form then shows on its field.
 */
export function refusal(work: () => Promise<unknown>): Promise<string | null>;
export function refusal(work: () => Promise<unknown>, field: string): Promise<FieldRefusal | null>;
export async function refusal(work: () => Promise<unknown>, field?: string): Promise<string | FieldRefusal | null> {
  try { await work(); return null; } catch (e) {
    const message = sentence(e instanceof Error ? e.message : String(e));
    return field ? { field, message } : message;
  }
}

/** A form's check that knows which field is wrong, by its name. */
export interface FieldRefusal { field: string; message: string }

/** What is wrong with the field `field` of a form. */
export const wrong = (field: string, message: string): FieldRefusal => ({ field, message });

/** An error that belongs to one field: `formErrors` shows it there. */
export class FieldError extends Error {
  constructor(readonly field: HTMLElement, message: string) { super(message); }
}

export interface FormErrors {
  /** Show an error: at its field (a `FieldError`, or `field` given), else in the form's own line. */
  show(e: unknown, field?: HTMLElement | null): void;
  clear(): void;
}

/** A field of cells with a button at its end that picks them on the sheet. `pick` answers with
 *  the cells as text, or null when the person went back. */
export function withPick(input: HTMLInputElement, pick: (now: string) => Promise<string | null>): HTMLElement {
  return el("span", { class: "pick-field" }, input, el("button", { class: "icon-btn", type: "button", title: "Pick on the sheet", "aria-label": "Pick on the sheet", onclick: async (e: Event) => {
    e.preventDefault();
    const picked = await pick(input.value);
    input.focus();
    if (picked === null) return;
    input.value = picked;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
  } }, icon("pick")));
}

/** What holds a field with its label and hint, and takes its error under them. */
const FIELD_BOX = ".field, .side-field, .what-row, .sort-level, fieldset";
const shown = (x: HTMLElement) => x.isConnected && x.offsetParent !== null;

/**
 * The errors of a form. One shows at a time: under its field, in place of the field's hint, and
 * tied to it; or in `line` (the form's alert line) when it is about no field. It goes as soon as
 * the person changes that field, or hides it by another choice; one in `line` goes with any change.
 */
export function formErrors(form: HTMLElement, line: HTMLElement): FormErrors {
  let at: { field: HTMLElement; text: HTMLElement } | null = null;
  const clear = () => {
    line.textContent = "";
    if (!at) return;
    markInvalid(at.field, false);
    at.text.remove();
    at = null;
  };
  const changed = (e: Event) => {
    const target = e.target as Node;
    // After the form's own listeners, which may show and hide fields.
    queueMicrotask(() => { if (!at ? line.textContent : at.field.contains(target) || !shown(at.field)) clear(); });
  };
  form.addEventListener("input", changed);
  form.addEventListener("change", changed);
  return {
    clear,
    show(e, field = e instanceof FieldError ? e.field : null) {
      clear();
      const message = e instanceof Error ? e.message : String(e);
      if (!field || !shown(field)) { line.textContent = message; return; }
      const text = el("span", { class: "field-error", role: "alert" }, message), box = field.closest<HTMLElement>(FIELD_BOX);
      // Inside a label the error would become part of the field's name: the caption alone is that.
      const caption = box?.matches("label") ? box.querySelector<HTMLElement>(":scope > span:first-child") : null;
      if (caption && !field.hasAttribute("aria-label") && !field.hasAttribute("aria-labelledby")) {
        caption.id ||= `field-name-${++errorSeq}`;
        field.setAttribute("aria-labelledby", caption.id);
      }
      if (box) box.append(text); else field.after(text);
      at = { field, text };
      markInvalid(field, text);
      text.scrollIntoView({ block: "nearest" });
    },
  };
}

let errorSeq = 0;
/**
 * U.11a: mark `field` as the one the error text `error` (which gets an id if it has none)
 * refers to: `aria-invalid`, described by the error, and focused. `false` clears the mark.
 */
export function markInvalid(field: HTMLElement | null | undefined, error: HTMLElement | false): void {
  if (!field) return;
  if (error === false) {
    field.removeAttribute("aria-invalid");
    const id = field.dataset.errorId;
    if (id) {
      const rest = (field.getAttribute("aria-describedby") ?? "").split(/\s+/).filter((x) => x && x !== id);
      if (rest.length) field.setAttribute("aria-describedby", rest.join(" ")); else field.removeAttribute("aria-describedby");
      delete field.dataset.errorId;
    }
    return;
  }
  error.id ||= `field-error-${++errorSeq}`;
  field.setAttribute("aria-invalid", "true");
  const ids = (field.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
  if (!ids.includes(error.id)) field.setAttribute("aria-describedby", [...ids, error.id].join(" "));
  field.dataset.errorId = error.id;
  field.focus();
}

export interface ToastAction { label: string; run: () => void; /** An Undo: the revision its message is about (`retireUndo`). */ at?: number }

/** A message never covers the buttons of a panel: it stands in the middle of the grid beside the
 *  panel, and above one that takes the whole width of a narrow window. */
export function placeToast(): void {
  if (!toastHost) return;
  const panel = document.querySelector(".right-panel")?.getBoundingClientRect(), { style } = toastHost;
  style.bottom = style.left = style.maxWidth = "";
  if (!panel || !panel.width || document.querySelector(".backdrop")) return;
  if (panel.left < 200) style.bottom = `${Math.min(innerHeight - 56, Math.round(innerHeight - panel.top + 8))}px`;
  else { style.left = `${Math.round(panel.left / 2)}px`; style.maxWidth = `${Math.min(480, Math.round(panel.left - 16))}px`; }
}

/** The Undo of a message goes once something later than its change can be undone: a button that
 *  is still there then would seem to take back the latest change. */
export function retireUndo(last: number): void {
  const button = toastHost?.querySelector<HTMLElement>(".toast-action[data-at]");
  if (button && Number(button.dataset.at) < last) button.remove();
}

/** Put away a message of kind "info" that offers advice: something that needs a decision came up. */
export function dismissAdvice(): void {
  toastHost?.querySelector(".toast-info")?.remove();
}

/** Where messages show. It is there before the first one, so that a screen reader follows it. */
export function toastRoom(): HTMLElement {
  if (!toastHost) {
    toastHost = el("div", { class: "toasts", role: "status" });
    document.body.append(toastHost);
    addEventListener("resize", placeToast);
  }
  return toastHost;
}

/** The message that shows, and what is done when it goes without an answer. */
let showing: { t: HTMLElement; left?: () => void } | undefined;

/** Show a message. What is returned tells by `isConnected` whether it is still there. `left` is called when it goes
 *  without an answer: another message takes its place, or its time is over. */
export function toast(message: string, kind: "info" | "error" | "success" = "info", ms = 4000,
  action?: ToastAction | ToastAction[], left?: () => void): HTMLElement {
  const host = toastRoom();
  host.classList.remove("toasts-behind");
  const actions = action ? [action].flat() : [];
  const t = el("div", { class: `toast toast-${kind}` },
    kind === "info" ? null : icon(kind === "error" ? "warning" : "check"), el("span", { class: "toast-text" }, sentence(message)),
    el("div", { class: "toast-actions" },
      ...actions.map((a) => el("button", { class: "btn toast-action", type: "button", ...(a.at === undefined ? {} : { "data-at": String(a.at) }), onclick: () => { t.remove(); a.run(); } }, a.label)),
      el("button", { class: "icon-btn toast-close", type: "button", "aria-label": "Close", title: "Close", onclick: () => t.remove() }, icon("x"))));
  placeToast();
  // One message at a time: the newest replaces what is showing.
  const before = showing?.t.isConnected ? showing.left : undefined;
  showing = { t, left };
  host.replaceChildren(t);
  before?.();
  // A toast with an action stays long enough to use it.
  const stays = (kind === "error" ? ms * 2 : ms) * (actions.length ? 2 : 1);
  // One without an end stays until it is closed, or another one comes.
  if (Number.isFinite(stays)) setTimeout(() => { if (t.isConnected) { t.remove(); left?.(); } }, stays);
  return t;
}

/**
 * U.11a: mark `button` busy while work it started is in flight: it cannot be pressed twice, and
 * says so (`aria-disabled`, `aria-busy`). It is not `disabled`, which would drop the focus to the
 * page. Returns the function that restores it.
 */
export function busy(button: HTMLButtonElement): () => void {
  if (isBusy(button)) return () => {};
  const stop = (e: Event) => { e.preventDefault(); e.stopImmediatePropagation(); };
  button.setAttribute("aria-busy", "true");
  button.setAttribute("aria-disabled", "true");
  // Enter in a field presses the form's button too, so this holds for both.
  button.addEventListener("click", stop, true);
  return () => {
    button.removeAttribute("aria-busy");
    button.removeAttribute("aria-disabled");
    button.removeEventListener("click", stop, true);
  };
}

/** Whether work that `button` started is still in flight. */
export const isBusy = (button: HTMLButtonElement): boolean => button.getAttribute("aria-busy") === "true";

/**
 * U.11a: disable `button` with the reason it cannot be used here (its tooltip and accessible
 * description), or enable it again with `reason` false. `title` is the tooltip it has when enabled.
 */
export function disabledFor(button: HTMLButtonElement, reason: string | false, title: string): void {
  button.disabled = !!reason;
  button.title = reason || title;
}

export type MenuItem =
  /** `disabled` as text disables the item and shows why in place of its shortcut (U.04a). */
  | { label: string; action: () => void; danger?: boolean; disabled?: boolean | string; hint?: string;
    icon?: IconName; /** One of a set of choices: the chosen one has a tick. */ checked?: boolean;
    /** Its action shows another menu in place of this one. */ opens?: boolean;
    /** A switch of its own, not one of a set: it has a box, empty while it is off. */ toggle?: boolean;
    /** The rows of a menu beside this one (`submenu`); `action` is not used then. */ items?: MenuItem[] }
  | "sep";

/** An item that opens a menu of its own beside it; off when all of its items are, for one reason. */
export function submenu(label: string, items: MenuItem[], more: { icon?: IconName; hint?: string; disabled?: string | false } = {}): MenuItem {
  const reasons = new Set(items.flatMap((i) => (i === "sep" ? [] : [i.disabled || ""]))), same = reasons.size === 1 ? [...reasons][0] : "";
  return { label, items, action: () => {}, ...more, disabled: more.disabled || same || undefined };
}

/** Run what a menu or the command search was asked for. When it opens a panel beside the grid the
 *  focus goes into the panel: it would otherwise stay on the menu's button, many Tabs away. */
export function intoPanel(run: () => unknown): void {
  const slot = ".right-slot > *", before = document.querySelector(slot), from = document.activeElement;
  run();
  const panel = document.querySelector<HTMLElement>(slot);
  if (!panel || panel === before || panel.contains(document.activeElement) || document.querySelector(".backdrop")) return;
  // The panel it takes the place of gave the focus back to the cells.
  if (document.activeElement !== from && !nothingFocused() && !document.activeElement?.matches(".grid-host")) return;
  const enter = () => {
    const first = [...(panel.querySelector(".right-panel-body") ?? panel).querySelectorAll<HTMLElement>("button, input, select, textarea, [tabindex='0']")].find((x) => !(x as HTMLButtonElement).disabled && x.offsetParent !== null);
    if (!first) panel.tabIndex = -1;
    (first ?? panel).focus({ preventScroll: true });
  };
  enter();
  // What it shows may come a moment later, in place of what had the focus.
  const seen = new MutationObserver(() => { if (panel.isConnected && (nothingFocused() || document.activeElement === panel)) enter(); });
  seen.observe(panel, { childList: true, subtree: true });
  setTimeout(() => seen.disconnect(), 1_500);
}

let openMenu: HTMLElement | null = null;

let menuOpener: HTMLElement | null = null;
let menuCleanup: (() => void) | null = null;

// Safari does not focus a clicked button, so what opened a menu or dialog cannot always be
// read from document.activeElement: the control last pressed is the fallback.
let lastPressed: HTMLElement | null = null;
if (typeof document !== "undefined") {
  document.addEventListener("pointerdown", (e) => {
    lastPressed = e.target instanceof Element ? e.target.closest<HTMLElement>("button, a[href], input, select, textarea, [role=menuitem], [role=tab], [tabindex]") : null;
  }, true);
}

/** Nothing has focus (Safari after a click on a button). */
const nothingFocused = () => !document.activeElement || document.activeElement === document.body;

/** What is opening a menu or dialog now: the focused element, or the control just pressed. */
export function currentOpener(): HTMLElement | null {
  if (!nothingFocused() && document.activeElement instanceof HTMLElement) return document.activeElement;
  return lastPressed?.isConnected ? lastPressed : null;
}

export function closeMenu(): void {
  menuCleanup?.();
  menuCleanup = null;
  if (!openMenu) return;
  const hadFocus = openMenu.contains(document.activeElement) || nothingFocused();
  openMenu.remove();
  openMenu = null;
  // Return focus to whatever opened the menu, as keyboard users expect.
  if (hadFocus && menuOpener?.isConnected) menuOpener.focus();
  menuOpener = null;
}

/** What was chosen in a menu or a picker is carried out, and the focus is back on the button that
 *  opened it: a `carriedout` event there says so, for those that send the keyboard on. */
export function carriedOut(opener: HTMLElement | null): void {
  if (opener && document.activeElement === opener && !openMenu) opener.dispatchEvent(new CustomEvent("carriedout", { bubbles: true }));
}

/** A menu opens (`menuopens`), or what was chosen in it is about to be done (`menuruns`): an event at what opened it
 *  says so. What is chosen is for what the page showed when the menu opened: false when a listener says that this is
 *  not there any more. */
const tellMenu = (type: "menuopens" | "menuruns", opener: HTMLElement | null): boolean =>
  (opener?.isConnected ? opener : document.body).dispatchEvent(new CustomEvent(type, { bubbles: true, cancelable: true }));

interface MenuOptions {
  /** ArrowLeft / ArrowRight in the menu: move to the neighbouring menu of a menu bar. */
  onArrow?: (direction: -1 | 1) => void;
  /** Called however the menu closes. */
  onClose?: () => void;
  /** Where the menu ends instead when it does not fit below `y` (its opener's top edge). */
  above?: number;
  /** Accessible name of the menu (the menu bar item that opened it). */
  label?: string;
  /** The menu holds the options of a form control (shell/dropdown.ts, selectBox). */
  listbox?: boolean;
  /** The options are values for the cell under it: they line up with the cell's text. */
  values?: boolean;
  /** At least this wide: the control it belongs to. */
  minWidth?: number;
  /** It hangs from a button it must not cover: too long for the window, it scrolls. */
  hang?: boolean;
}

/** Keys ("⌘Z", "Alt+↓", "F2") rather than words. */
export const isShortcut = (hint: string): boolean => /[⌘⇧⌥⌃]|^(Ctrl|Alt|Shift|Cmd)\+|^F\d+$/.test(hint);

const leading = (name: IconName) => el("span", { class: `menu-lead-icon${name === "check" ? " menu-tick" : ""}`, "aria-hidden": "true" }, icon(name));

const watched = new WeakMap<HTMLElement, () => void>();

/** Mark a box that scrolls sideways with the sides it has more on (`data-more`): the style fades
 *  them, so that a cut word or number does not read as a whole one. */
export function edges(box: HTMLElement): HTMLElement {
  // Drawn again: the same box, with other things in it.
  watched.get(box)?.();
  const mark = () => {
    const over = box.scrollWidth - box.clientWidth, at = box.scrollLeft;
    const more = [over > 1 && at > 1 ? "left" : "", over > 1 && at < over - 1 ? "right" : ""].filter(Boolean).join(" ");
    if (more) box.dataset.more = more; else delete box.dataset.more;
  };
  box.addEventListener("scroll", mark, { passive: true });
  const seen = new ResizeObserver(mark);
  seen.observe(box);
  for (const child of box.children) seen.observe(child);
  watched.set(box, () => { seen.disconnect(); box.removeEventListener("scroll", mark); });
  return box;
}

/** The box is gone for good: stop watching it. */
export function unwatch(box: HTMLElement): void { watched.get(box)?.(); watched.delete(box); }

/** Mark a box that scrolls down while it has more below (`data-below`): the style fades its last
 *  line, so that a list cut by its edge does not read as the whole of it. */
export function moreBelow(box: HTMLElement): HTMLElement {
  const mark = () => { box.toggleAttribute("data-below", box.scrollHeight - box.clientHeight - box.scrollTop > 2); };
  box.addEventListener("scroll", mark, { passive: true });
  const seen = new ResizeObserver(mark), watch = () => { for (const child of box.children) seen.observe(child); mark(); };
  seen.observe(box);
  new MutationObserver(watch).observe(box, { childList: true });
  watch();
  return box;
}

/** The rows of one menu, of a menu bar item or beside one. `act` runs an item that was chosen and
 *  `sub` opens the menu of one that has its own. */
function menuBox(items: MenuItem[], opts: MenuOptions, act: (item: Exclude<MenuItem, "sep">) => void, sub: (button: HTMLButtonElement, item: Exclude<MenuItem, "sep">, focus: boolean) => void): HTMLElement {
  const menu = el("div", { class: `menu${opts.listbox ? " menu-list" : ""}${opts.values ? " menu-values" : ""}`, role: opts.listbox ? "listbox" : "menu", "aria-label": opts.label ?? false });
  if (opts.minWidth) menu.style.minWidth = `${Math.round(opts.minWidth)}px`;
  let typed = "", typedAt = 0;
  menu.addEventListener("keydown", (e) => {
    // A menu opened inside this one (a narrow window) has its own keys.
    if ((e.target as Element).closest(".menu") !== menu) return;
    // Disabled items stay reachable (U.11a): keyboard and screen-reader users hear the reason.
    const buttons = [...menu.querySelectorAll<HTMLButtonElement>(":scope > .menu-item")];
    const i = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const next = e.key === "ArrowDown" ? (i + 1) % buttons.length : (i - 1 + buttons.length) % buttons.length;
      buttons[next]?.focus();
    } else if (e.key === "Home" || e.key === "End") {
      e.preventDefault();
      buttons[e.key === "Home" ? 0 : buttons.length - 1]?.focus();
    } else if (e.key === "ArrowRight" && buttons[i]?.getAttribute("aria-haspopup") && buttons[i].getAttribute("aria-disabled") !== "true") {
      e.preventDefault();
      e.stopPropagation();
      buttons[i].click();
    } else if ((e.key === "ArrowLeft" || e.key === "ArrowRight") && opts.onArrow) {
      e.preventDefault();
      e.stopPropagation();
      opts.onArrow(e.key === "ArrowLeft" ? -1 : 1);
    } else if (e.key === "Tab" || e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closeMenu();
    } else if (e.key.length === 1 && e.key !== " " && !e.metaKey && !e.ctrlKey && !e.altKey) {
      // Typing goes to the next item that starts with it.
      e.preventDefault();
      typed = (e.timeStamp - typedAt < 700 ? typed : "") + e.key.toLowerCase();
      typedAt = e.timeStamp;
      const from = typed.length === 1 ? i + 1 : Math.max(0, i);
      [...buttons.slice(from), ...buttons.slice(0, from)].find((b) => b.querySelector("span")?.textContent?.trim().toLowerCase().startsWith(typed))?.focus();
    }
  });
  // Icons and ticks sit in one column at the left, kept free for every item when any has one.
  const ticked = (label: string) => label.startsWith("✓ ");
  if (items.some((i) => i !== "sep" && (i.icon || i.checked !== undefined || ticked(i.label)))) menu.classList.add("menu-lead");
  // A reason that several items of a group share is said once, under the last of them; each keeps
  // it as its description.
  const groups = items.reduce<number[]>((all, i) => [...all, (all[all.length - 1] ?? 0) + (i === "sep" ? 1 : 0)], []);
  const shares = (at: number): number[] => {
    const item = items[at];
    return item === "sep" || typeof item.disabled !== "string" ? [] : items.flatMap((x, i) => (x !== "sep" && groups[i] === groups[at] && x.disabled === item.disabled ? [i] : []));
  };
  for (const [at, item] of items.entries()) {
    if (item === "sep") {
      menu.append(el("div", { class: "menu-sep" }));
      continue;
    }
    const same = shares(at), shared = same.length > 1;
    // A disabled item is aria-disabled rather than disabled, so it keeps focus and its reason
    // (the title, which becomes its accessible description) is announced; activating it does nothing.
    const button: HTMLButtonElement = el(
      "button",
      {
        class: `menu-item${item.danger ? " danger" : ""}`,
        type: "button",
        role: opts.listbox ? "option" : item.checked === undefined ? "menuitem" : item.toggle ? "menuitemcheckbox" : "menuitemradio",
        [opts.listbox ? "aria-selected" : "aria-checked"]: item.checked === undefined ? false : String(item.checked),
        "aria-disabled": item.disabled ? "true" : false,
        "aria-haspopup": item.items || item.opens ? "menu" : false,
        "aria-expanded": item.items ? "false" : false,
        title: typeof item.disabled === "string" ? item.disabled : false,
        onclick: () => { if (item.disabled) return; if (item.items) sub(button, item, true); else act(item); },
      },
      el("span", {}, ticked(item.label) ? el("span", { class: "menu-tick-text" }, "✓ ") : null, ticked(item.label) ? item.label.slice(2) : item.label),
      item.toggle ? el("span", { class: "menu-lead-icon", "aria-hidden": "true" }, el("span", { class: "menu-box" }, item.checked ? icon("check", 12) : null))
        : item.checked || ticked(item.label) ? leading("check") : item.icon ? leading(item.icon) : null,
      typeof item.disabled === "string" && !shared ? el("span", { class: "menu-hint menu-reason" }, item.disabled)
        : item.items || item.opens ? el("span", { class: "menu-more" }, item.hint ?? "", icon("chevron", 12))
          : item.hint && (!shared || isShortcut(item.hint)) ? el("span", { class: `menu-hint${isShortcut(item.hint) ? " menu-key" : ""}` }, item.hint) : null,
    );
    // The pointer resting on an item opens its menu, and closes the one of another item.
    button.addEventListener("pointerenter", (e) => { if (e.pointerType === "mouse") sub(button, item, false); });
    menu.append(button);
    if (shared && same[same.length - 1] === at) menu.append(el("div", { class: "menu-note", "aria-hidden": "true" }, item.disabled as string));
  }
  return menu;
}

/** How long the pointer rests on an item before its menu opens, or before another one's closes:
 *  long enough to move across to the open menu. */
const REST = 150, CROSS = 300;
/** The least room a menu beside an item needs (`.menu`, 220 px, and the edge of the window). */
const SIDE_MIN = 228;

export function showMenu(items: MenuItem[], x: number, y: number, opts: MenuOptions = {}): void {
  closeMenu();
  menuOpener = currentOpener();
  tellMenu("menuopens", menuOpener);
  const act = (item: Exclude<MenuItem, "sep">) => {
    const opener = menuOpener;
    closeMenu();
    // The options of a form control are for nothing on the page.
    if (!opts.listbox && !tellMenu("menuruns", opener)) return;
    intoPanel(item.action);
    // "…" says that a question comes first.
    if (!item.label.endsWith("…")) carriedOut(opener);
  };
  let open: { box: HTMLElement; button: HTMLButtonElement; top: number; under: boolean } | null = null, resting = 0;
  const closeSub = (refocus: boolean) => {
    clearTimeout(resting);
    if (!open) return;
    const { box, button } = open;
    open = null;
    const inside = box.contains(document.activeElement);
    button.setAttribute("aria-expanded", "false");
    if (refocus || inside) button.focus({ preventScroll: true });
    box.remove();
  };
  const openSub = (button: HTMLButtonElement, item: Exclude<MenuItem, "sep">, focus: boolean) => {
    if (open?.button !== button) {
      closeSub(false);
      const box = menuBox(item.items!, { label: item.label, onArrow: (d) => (d < 0 ? closeSub(true) : opts.onArrow?.(1)) }, act, () => {});
      box.classList.add("menu-side");
      box.addEventListener("pointerenter", () => clearTimeout(resting));
      open = { box, button, top: button.getBoundingClientRect().top, under: false };
      button.setAttribute("aria-expanded", "true");
      menu.after(box);
      // At the right of its item, or at the left when there is no room.
      const at = button.getBoundingClientRect(), size = box.getBoundingClientRect(), edge = menu.getBoundingClientRect();
      const left = edge.right - 3 + size.width <= innerWidth - 8 ? edge.right - 3 : edge.left + 3 - size.width;
      if (left < 8) {
        // No room at either side: it opens under its item, inside the menu, so that neither covers the other.
        open.under = true;
        box.classList.add("menu-under");
        button.after(box);
        // Opening it does not make the menu wider.
        menu.style.width = `${edge.width}px`;
        const all = menu.getBoundingClientRect();
        menu.style.left = `${Math.max(8, Math.min(all.left, innerWidth - all.width - 8))}px`;
        menu.style.top = `${Math.max(8, Math.min(all.top, innerHeight - all.height - 8))}px`;
        box.scrollIntoView({ block: "nearest" });
        button.scrollIntoView({ block: "nearest" });
      } else {
        box.style.left = `${left}px`;
        box.style.top = `${Math.max(8, Math.min(at.top - 5, innerHeight - size.height - 8))}px`;
      }
    }
    if (focus) (open!.box.querySelector<HTMLElement>(".menu-item:not([aria-disabled])") ?? open!.box.querySelector<HTMLElement>(".menu-item"))?.focus({ preventScroll: true });
  };
  /** Whether a menu has room at one side of this one; its own width is known once it is open. */
  const fitsBeside = () => { const r = menu.getBoundingClientRect(); return Math.max(innerWidth - r.right, r.left) >= SIDE_MIN; };
  const menu = menuBox(items, opts, act, (button, item, focus) => {
    clearTimeout(resting);
    // Pressed again, the item closes the menu under it.
    if (focus) { if (open?.under && open.button === button) closeSub(true); else openSub(button, item, true); return; }
    // The items of a menu that opens in place would move under a pointer that only passes.
    if (open?.button === button || open?.under || (item.items && !fitsBeside())) return;
    if (item.items && !item.disabled) resting = window.setTimeout(() => openSub(button, item, false), open ? CROSS : REST);
    else if (open) resting = window.setTimeout(() => closeSub(false), CROSS);
  });
  // Moving on with the keys leaves the menu of an item.
  menu.addEventListener("focusin", (e) => { if (open && e.target !== open.button && !open.box.contains(e.target as Node)) closeSub(false); });
  menu.addEventListener("scroll", () => { if (open && !open.under && Math.abs(open.button.getBoundingClientRect().top - open.top) > 1) closeSub(false); }, { passive: true });
  // Over a dialog the menu belongs to it, so assistive technology does not count it as outside.
  (menuOpener?.closest(".backdrop") ?? document.body).append(menu);
  if (opts.hang) { menu.style.maxHeight = `${Math.max(160, innerHeight - y - 8)}px`; menu.classList.add("menu-hang"); moreBelow(menu); }
  // The options of a control in a dialog stay within its sides when they have the room there.
  const dialog = opts.listbox ? menuOpener?.closest(".dialog")?.getBoundingClientRect() : undefined;
  const inside = dialog && menu.offsetWidth <= dialog.width - 16 ? dialog : null;
  const r = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(8, Math.min(x, (inside?.right ?? innerWidth) - r.width - 8))}px`;
  const up = opts.above !== undefined && y + r.height > innerHeight - 8;
  menu.style.top = `${Math.max(8, up ? opts.above! - r.height : Math.min(y, innerHeight - r.height - 8))}px`;
  openMenu = menu;
  // A list opens at what is chosen; a menu of the menu bar at its top, whatever is on in it.
  const chosen = opts.hang ? null : menu.querySelector<HTMLButtonElement>('.menu-item[aria-checked="true"], .menu-item[aria-selected="true"]');
  if (chosen) menu.scrollTop = chosen.offsetTop - (menu.clientHeight - chosen.offsetHeight) / 2;
  (chosen ?? menu.querySelector<HTMLButtonElement>(".menu-item:not([aria-disabled])") ?? menu.querySelector<HTMLButtonElement>(".menu-item"))?.focus({ preventScroll: true });
  // Outside clicks and Escape close the menu; the listeners go away with it however it closes.
  const outside = (e: Event) => !menu.contains(e.target as Node) && !open?.box.contains(e.target as Node) && closeMenu();
  const esc = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    // The menu beside an item closes first.
    if (open) { e.preventDefault(); e.stopPropagation(); closeSub(true); return; }
    // Only the menu closes: a dialog or a panel under it stays, wherever the focus is.
    e.preventDefault(); e.stopPropagation(); closeMenu();
  };
  const timer = setTimeout(() => {
    document.addEventListener("mousedown", outside, true);
    document.addEventListener("keydown", esc, true);
  });
  menuCleanup = () => {
    // The focus goes back to the menu's opener from here too.
    closeSub(false);
    opts.onClose?.();
    clearTimeout(timer);
    document.removeEventListener("mousedown", outside, true);
    document.removeEventListener("keydown", esc, true);
  };
}

interface Field {
  name: string;
  label: string;
  value?: string;
  placeholder?: string;
  type?: "text" | "textarea" | "select" | "number" | "password" | "date";
  options?: { value: string; label: string }[];
  hint?: string;
  mono?: boolean;
  /** Pick the cells it names on the sheet (`withPick`). */
  pick?: (now: string) => Promise<string | null>;
  /** A heading drawn before the first field that names it; fields with the same group follow it. */
  group?: string;
  /** Shown only while this holds for the form's current values (a hidden field keeps its value). */
  when?: (v: Record<string, string>) => boolean;
}

let modalSeq = 0;

/**
 * Show `dialog` as a modal: labelled by its heading, focus kept inside while open and
 * returned to the opener afterwards, Escape and outside clicks call `onCancel`.
 */
export function openModal(dialog: HTMLElement, onCancel: () => void, role: "dialog" | "alertdialog" = "dialog"): { close: () => void } {
  const opener = currentOpener();
  dialog.setAttribute("role", role);
  dialog.setAttribute("aria-modal", "true");
  // Named by its heading, also when the dialog draws itself later or changes what it shows.
  const name = () => {
    const heading = dialog.querySelector("h2");
    if (!heading || (heading.id && dialog.getAttribute("aria-labelledby") === heading.id)) return;
    heading.id ||= `dialog-title-${++modalSeq}`;
    dialog.setAttribute("aria-labelledby", heading.id);
  };
  name();
  // Read out with the name: what a question is about, and what cannot be taken back.
  const words = dialog.hasAttribute("aria-describedby") ? [] : [...dialog.querySelectorAll<HTMLElement>("[data-describes], .signoff > p:not(.eyebrow, .mono)")];
  for (const w of words) w.id ||= `dialog-words-${++modalSeq}`;
  if (words.length) dialog.setAttribute("aria-describedby", words.map((w) => w.id).join(" "));
  /** What Tab reaches in the dialog, in order. */
  const stops = () => [...dialog.querySelectorAll<HTMLElement>("button, input, select, textarea, a[href], [tabindex]")]
    .filter((x) => x.tabIndex >= 0 && !(x as HTMLButtonElement).disabled && x.offsetParent !== null);
  const backdrop = el("div", { class: "backdrop", onmousedown: (e: Event) => e.target === backdrop && onCancel() }, dialog);
  backdrop.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onCancel();
    } else if (e.key === "Tab") {
      const focusable = stops();
      if (!focusable.length) return;
      const first = focusable[0], last = focusable[focusable.length - 1];
      if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
    }
  });
  // Safari does not focus a clicked button, so focus can leave the dialog for the page body:
  // keep Escape and Tab working for the topmost dialog wherever focus is, and bring focus
  // back to the dialog when a click inside it leaves focus nowhere.
  if (!dialog.hasAttribute("tabindex")) dialog.tabIndex = -1;
  const outside = (e: KeyboardEvent) => {
    const top = [...document.querySelectorAll(".backdrop")].at(-1) === backdrop;
    if (!top || e.defaultPrevented || backdrop.contains(document.activeElement)) return;
    if (e.key === "Escape") {
      e.preventDefault();
      onCancel();
    } else if (e.key === "Tab") {
      e.preventDefault();
      dialog.focus({ preventScroll: true });
    }
  };
  const refocus = () => setTimeout(() => {
    if (backdrop.isConnected && !backdrop.contains(document.activeElement)) dialog.focus({ preventScroll: true });
  });
  document.addEventListener("keydown", outside);
  dialog.addEventListener("mousedown", refocus);
  // What had the focus can go away while the dialog redraws itself. The focus then goes to what
  // stands in its place, not to the page behind.
  let last: HTMLElement | null = null, place = 0;
  dialog.addEventListener("focusin", (e) => { last = e.target as HTMLElement; place = Math.max(0, stops().indexOf(last)); });
  const kept = new MutationObserver(() => {
    name();
    const now = document.activeElement;
    if (!last || backdrop.inert || !backdrop.isConnected || (now && now !== document.body && now !== last)) return;
    if (shown(last)) { if (now !== last && !(last as HTMLButtonElement).disabled) last.focus({ preventScroll: true }); return; }
    const all = stops();
    (all[Math.min(place, all.length - 1)] ?? dialog).focus({ preventScroll: true });
  });
  kept.observe(dialog, { childList: true, subtree: true, attributes: true, attributeFilter: ["disabled", "hidden"] });
  // A dialog opened over another: the one beneath is inert (and out of the accessibility
  // tree) until this one closes, so only the topmost modal is reachable.
  const beneath = [...document.querySelectorAll<HTMLElement>(".backdrop")].filter((b) => !b.inert);
  for (const b of beneath) b.inert = true;
  // A message from before goes behind the dialog; one that comes while it is open stands over it.
  toastHost?.classList.add("toasts-behind");
  document.body.append(backdrop);
  // Whoever opens the dialog may focus a field of it next; until then the focus is not left behind.
  dialog.focus({ preventScroll: true });
  return {
    close: () => {
      document.removeEventListener("keydown", outside);
      kept.disconnect();
      backdrop.remove();
      for (const b of beneath) b.inert = false;
      if (opener?.isConnected) opener.focus({ preventScroll: true });
      // It was opened from the "More tools" panel, which closed behind it: its button instead.
      if (opener?.closest(".tool-overflow") && document.activeElement !== opener) document.querySelector<HTMLElement>(".tool-more")?.focus({ preventScroll: true });
    },
  };
}

/** A wide dialog with a Close button whose body `render` fills (and may fill again); an
 *  error it throws is shown in the body. `lede` is a line under the title. `sheet`: in the shell
 *  of `dialogParts`, as every newer dialog; `size` "normal" when the body needs no more. */
export function panelDialog(title: string, render: (body: HTMLElement, close: () => void) => Promise<void>, opts: { lede?: string; sheet?: boolean; size?: "wide" | "normal" } = {}): void {
  // Errors of the panel's own actions show in it (`toastError(e, body)`), not only in a toast.
  const body = el("div", { class: "panel-body", "data-errors": true });
  const lede = opts.lede ? el("p", { class: "dialog-lede" }, opts.lede) : null;
  const shut = el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Close");
  const box = opts.sheet
    ? el("div", { class: `dialog${opts.size === "normal" ? "" : " wide"} sheet-dialog` }, ...dialogParts(title, [lede, body], [shut], () => modal.close()))
    : el("div", { class: "dialog wide" }, el("h2", {}, title), lede, body, el("div", { class: "dialog-actions" }, shut));
  const modal = openModal(box, () => modal.close());
  render(body, () => modal.close()).catch((e) => body.replaceChildren(el("p", { role: "alert" }, (e as Error).message)));
}

/** The shell of a dialog: a head with the title (the dialog's name) and a close button, a body
 *  that scrolls, and a foot that always shows, with the buttons: another way out at the left, then
 *  Cancel, then the main one at the right. The dialog itself has the class `sheet-dialog`; with
 *  `wide` it has the second of the two sizes. An alert line given in the body (`dialog-error`)
 *  stands above the foot, so that it is never scrolled out of view. */
export function dialogParts(title: string, body: Child[], actions: Child[], close: () => void): HTMLElement[] {
  const alerts = body.filter((x): x is HTMLElement => x instanceof HTMLElement && x.classList.contains("dialog-error"));
  return [
    el("header", { class: "gd-head" }, el("h2", {}, title), el("button", { class: "icon-btn", type: "button", "aria-label": "Close", title: "Close", onclick: close }, icon("x"))),
    el("div", { class: "sheet-dialog-body" }, ...body.filter((x) => !alerts.includes(x as HTMLElement))),
    ...alerts,
    el("footer", { class: "gd-foot" }, ...actions),
  ];
}

interface FormOptions {
  /** In the Get data shape (`dialogParts`), with these lines or lists before the fields. */
  parts?: Child[];
  /** The same, after the fields. */
  after?: Child[];
  /** The id of what is read out with the dialog's name, asked again when a value changes. */
  described?: () => string | null;
  /** Called with the values at the start and whenever they change. */
  changed?: (v: Record<string, string>) => void;
  /** A second way out, at the left of the foot: it runs as the form's check does. */
  other?: { label: string; run: () => Promise<string | null> };
}

/** Modal form. Resolves with field values, or null when cancelled. `validate` answers why not: a
 *  `FieldRefusal` shows at its field, a plain reason above the buttons (or at the only field). */
export function formDialog(
  title: string,
  fields: Field[],
  submitLabel = "Save",
  validate?: (v: Record<string, string>) => Promise<string | FieldRefusal | null> | string | FieldRefusal | null,
  options: FormOptions = {},
): Promise<Record<string, string> | null> {
  return new Promise((resolve) => {
    const inputs = new Map<string, HTMLInputElement | HTMLTextAreaElement | Select>();
    const error = el("div", { class: "dialog-error", role: "alert", id: `dialog-error-${++modalSeq}` });
    const submitButton = el("button", { type: "submit", class: "btn btn-primary" }, submitLabel);
    const conditional: { f: Field; node: HTMLElement }[] = [];
    const headings: { group: string; node: HTMLElement }[] = [];
    let lastGroup: string | undefined;
    const nodes = fields.flatMap((f) => {
      let input: HTMLInputElement | HTMLTextAreaElement | Select;
      if (f.type === "textarea") {
        input = el("textarea", { name: f.name, rows: 6, placeholder: f.placeholder ?? "", class: f.mono ? "mono" : "" });
        input.value = f.value ?? "";
      } else if (f.type === "select") {
        input = selectBox({ name: f.name, "aria-label": f.label }, ...(f.options ?? []).map((o) => el("option", { value: o.value }, o.label)));
        input.value = f.value ?? f.options?.[0]?.value ?? "";
      } else {
        input = el("input", { name: f.name, type: f.type ?? "text", placeholder: f.placeholder ?? "", class: f.mono ? "mono" : "" });
        input.value = f.value ?? "";
      }
      inputs.set(f.name, input);
      const node = el("label", { class: "field", "data-group": f.group }, el("span", {}, f.label), f.pick ? withPick(input as HTMLInputElement, f.pick) : input, f.hint ? el("small", {}, f.hint) : null);
      if (f.when) conditional.push({ f, node });
      if (f.group && f.group !== lastGroup) {
        lastGroup = f.group;
        const h = el("h3", { class: "field-group" }, f.group);
        headings.push({ group: f.group, node: h });
        return [h, node];
      }
      return [node];
    });
    const cancel = el("button", { type: "button", class: "btn", onclick: () => finish(null) }, "Cancel");
    const { parts, other } = options;
    const more = other && el("button", { type: "button", class: "btn sheet-dialog-other", onclick: async () => {
      const done = busy(more as HTMLButtonElement), msg = await other.run();
      done();
      if (msg) errors.show(msg); else finish({});
    } }, other.label);
    const form = el("form", { class: parts ? "dialog sheet-dialog" : "dialog", onsubmit: submit },
      ...(parts ? dialogParts(title, [...parts, ...nodes, ...(options.after ?? []), error], [more, cancel, submitButton], () => finish(null))
        : [el("h2", {}, title), ...nodes, error, el("div", { class: "dialog-actions" }, cancel, submitButton)]));
    // Fields that depend on other answers show and hide as those change; a group with nothing
    // to show loses its heading.
    const reveal = () => {
      const v = values();
      options.changed?.(v);
      const id = options.described?.();
      if (id) form.setAttribute("aria-describedby", id); else if (options.described) form.removeAttribute("aria-describedby");
      for (const c of conditional) c.node.hidden = !c.f.when!(v);
      for (const h of headings) h.node.hidden = ![...form.querySelectorAll<HTMLElement>(`.field[data-group="${CSS.escape(h.group)}"]`)].some((n) => !n.hidden);
    };
    if (conditional.length || options.changed) { form.addEventListener("input", reveal); form.addEventListener("change", reveal); }
    const errors = formErrors(form, error);
    reveal();
    const modal = openModal(form, () => finish(null));
    (inputs.values().next().value as HTMLElement | undefined)?.focus();

    function values(): Record<string, string> {
      const out: Record<string, string> = {};
      for (const [k, i] of inputs) out[k] = i.value;
      return out;
    }
    /** The field a refusal is about: the one it names, or the only one there is. */
    function refused(why: string | FieldRefusal): HTMLElement | null {
      if (typeof why !== "string") return inputs.get(why.field) ?? null;
      const all = [...inputs.values()].filter((i) => i.offsetParent !== null);
      return all.length === 1 ? all[0] : null;
    }
    async function submit(e: Event) {
      e.preventDefault();
      if (isBusy(submitButton)) return;
      const v = values();
      if (validate) {
        errors.clear();
        // Busy while the check runs: it cannot be sent twice.
        const done = busy(submitButton);
        let why: string | FieldRefusal | null;
        try { why = await validate(v); } finally { done(); }
        if (why) {
          errors.show(typeof why === "string" ? why : why.message, refused(why));
          return;
        }
      }
      finish(v);
    }
    function finish(v: Record<string, string> | null) {
      modal.close();
      resolve(v);
    }
  });
}

/**
 * A consequential confirmation. With `act`, confirming runs it while the button is busy: the
 * dialog closes once the server has done it, and a refusal stays in the dialog (U.11a).
 */
export function confirmDialog(title: string, message: string, confirmLabel = "Delete", act?: () => Promise<unknown>, tone: "danger" | "primary" = "danger"): Promise<boolean> {
  return new Promise((resolve) => {
    let settled = false;
    const done = (v: boolean) => { if (settled) return; settled = true; modal.close(); resolve(v); };
    const error = el("div", { class: "dialog-error", role: "alert" });
    const ok = el("button", { class: `btn btn-${tone}`, onclick: async () => {
      if (!act) { done(true); return; }
      if (isBusy(ok)) return;
      error.textContent = "";
      const restore = busy(ok);
      const msg = await refusal(act);
      restore();
      if (settled) return;
      if (msg === null) { done(true); return; }
      error.textContent = msg;
      ok.focus();
    } }, confirmLabel);
    const cancel = el("button", { class: "btn", onclick: () => done(false) }, "Cancel");
    const modal = openModal(
      el("div", { class: "dialog confirm-dialog sheet-dialog" }, ...dialogParts(title, [el("p", { "data-describes": true }, message), error], [cancel, ok], () => done(false))),
      () => done(false),
      "alertdialog",
    );
    // Enter changes nothing by accident: the way out has the focus.
    cancel.focus();
  });
}

/**
 * A question with several answers (the first is the default and gets focus). Resolves
 * with the chosen answer's `value`, or null when dismissed.
 */
export function choiceDialog(
  title: string,
  message: string,
  choices: { value: string; label: string; primary?: boolean }[],
): Promise<string | null> {
  return new Promise((resolve) => {
    const done = (v: string | null) => { modal.close(); resolve(v); };
    const buttons = choices.map((c) =>
      el("button", { class: `btn${c.primary ? " btn-primary" : ""}`, onclick: () => done(c.value) }, c.label));
    const modal = openModal(
      el("div", { class: "dialog confirm-dialog sheet-dialog" }, ...dialogParts(title, [el("p", { "data-describes": true }, message)],
        [el("button", { class: "btn", onclick: () => done(null) }, "Cancel"), ...buttons], () => done(null))),
      () => done(null),
      "alertdialog",
    );
    (buttons.find((_, i) => choices[i].primary) ?? buttons[0])?.focus();
  });
}
