// The toolbar's "More" menu. When the row is too short for its controls, those that do not fit
// move, as they are, into a small panel under a "More tools" button, and come back when there
// is room. What fits is measured each time, because the text, the font, the role and the server's
// settings all change how wide the controls are.

import { closeMenu, el } from "../ui";
import { rovingTools, tool } from "./toolbar";

export interface ToolbarOverflow {
  /** Measure again: controls were shown or hidden. */
  fit(): void;
  dispose(): void;
}

const isDivider = (e: Element) => e.classList.contains("tool-sep");

/** No divider starts or ends the row, or stands beside another. */
function trimDividers(row: HTMLElement[]): void {
  let before: HTMLElement | null = null;
  for (const e of row) {
    if (e.hidden || (e.classList.contains("format-bar") && !e.childElementCount)) continue;
    if (isDivider(e) && (!before || isDivider(before))) { e.remove(); continue; }
    before = e;
  }
  if (before && isDivider(before)) before.remove();
}

/** Watch `bar`. The extras (`extra()`) leave first, then words beside icons, then the controls of
 *  `group` (a part of it, the cell formats) from its end, then those of the bar itself; `last`
 *  (the Table's own tools) keeps its words longest and leaves last. */
export function toolbarOverflow(bar: HTMLElement, group: HTMLElement, last: HTMLElement): ToolbarOverflow {
  const abort = new AbortController();
  const { signal } = abort;
  const panel = el("div", { class: "tool-overflow", role: "group", "aria-label": "More tools", hidden: true });
  const more = tool("more", "More tools", () => (panel.hidden ? open() : close(true)), { class: "tool-more", title: "Tools that do not fit in this row" });
  more.setAttribute("aria-expanded", "false");
  more.hidden = true;
  const own = [...bar.children].filter((e): e is HTMLElement => e instanceof HTMLElement);
  const parts = [...group.children].filter((e): e is HTMLElement => e instanceof HTMLElement);
  last.before(more);
  const roving = rovingTools(bar);
  document.body.append(panel);

  const open = () => {
    closeMenu();
    panel.hidden = false;
    more.setAttribute("aria-expanded", "true");
    const r = more.getBoundingClientRect(), p = panel.getBoundingClientRect();
    panel.style.left = `${Math.max(8, Math.min(r.right - p.width, innerWidth - p.width - 8))}px`;
    // Below the formula bar, so that the address and the formula stay in view.
    const under = bar.nextElementSibling?.classList.contains("formula-bar") ? bar.nextElementSibling : bar;
    panel.style.top = `${under.getBoundingClientRect().bottom + 4}px`;
    panel.querySelector<HTMLElement>("button:not([hidden]):not(:disabled)")?.focus({ preventScroll: true });
  };
  const close = (refocus = false) => {
    if (panel.hidden) return;
    panel.hidden = true;
    more.setAttribute("aria-expanded", "false");
    if (refocus) more.focus({ preventScroll: true });
  };

  // A menu or colour picker opened from the panel belongs to it.
  document.addEventListener("mousedown", (e) => {
    const at = e.target as Element;
    if (!panel.contains(at) && !more.contains(at) && !at.closest?.(".menu")) close();
  }, { capture: true, signal });
  panel.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(true); return; }
    const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    if (!step) return;
    const all = [...panel.querySelectorAll<HTMLElement>("button:not([hidden]):not(:disabled)")];
    const i = all.indexOf(document.activeElement as HTMLElement);
    e.preventDefault();
    all[(i + step + all.length) % all.length]?.focus();
  }, { signal });
  more.addEventListener("keydown", (e) => { if (e.key === "Escape" && !panel.hidden) { e.preventDefault(); e.stopPropagation(); close(true); } }, { signal });
  // Toggles and choices leave the panel open for the next one; anything else is done with it.
  panel.addEventListener("click", (e) => {
    const b = (e.target as Element).closest("button");
    if (b && !b.hasAttribute("aria-pressed") && !b.hasAttribute("aria-haspopup") && b.getAttribute("aria-disabled") !== "true") close();
  }, { signal });

  let measured = "";
  const fit = () => {
    if (!bar.isConnected || !bar.clientWidth) return;
    // Nothing that changes the widths: leave the controls (and the focus) where they are.
    const state = [bar.clientWidth, innerWidth, group.hidden, ...[...own, ...parts].map((e) => (e.hidden ? 0 : `${e.dataset.extra !== undefined}${e.textContent}`))].join();
    if (state === measured) return;
    measured = state;
    const focused = document.activeElement;
    // Everything back in its place, then out again from the end until the rest fits.
    group.append(...parts);
    bar.append(...own);
    last.before(more);
    panel.replaceChildren();
    more.hidden = true;
    const over = () => bar.scrollWidth > bar.clientWidth;
    const shown = (e: HTMLElement) => !e.hidden && e !== group && e !== more && e.tagName !== "INPUT";
    const out = new Set<HTMLElement>();
    const leave = (tools: HTMLElement[]) => {
      for (const e of tools) {
        if (!over()) return;
        more.hidden = false;
        out.add(e);
        e.remove();
      }
    };
    const inGroup = group.hidden ? [] : parts.filter(shown).reverse();
    const inBar = own.filter((e) => shown(e) && e !== last).reverse();
    bar.classList.remove("short", "shorter", "shortest");
    const isExtra = (e: HTMLElement) => e.dataset.extra !== undefined;
    // The extras always stand in the panel: the row looks the same wherever the selection is.
    for (const e of [...inBar.filter(isExtra), ...inGroup.filter(isExtra)]) { more.hidden = false; out.add(e); e.remove(); }
    if (over()) bar.classList.add("short");
    if (over()) {
      // Undo, Redo and Get data stay on the narrowest window.
      const stays = (e: HTMLElement) => e === own[0] || e === own[1] || e.classList.contains("tool-primary");
      leave([...inGroup, ...inBar].filter((e) => !isExtra(e) && !stays(e)));
      if (over()) bar.classList.add("shorter");
      if (over()) bar.classList.add("shortest");
      leave(inBar.filter(stays));
      // One control of a set (align left, say) does not stay behind alone.
      const every = parts.filter((e) => shown(e) && !isExtra(e)), rest = every.filter((e) => !out.has(e)), end = rest[rest.length - 1], next = every[rest.length];
      if (end && next && !isDivider(end) && !isDivider(next) && rest.length > 1 && isDivider(rest[rest.length - 2])) { out.add(end); end.remove(); }
    }
    // A line for each group; what the row's own dividers part is one group here.
    const lines: HTMLElement[][] = [[]];
    for (const e of [...parts, null, ...own]) {
      if (!e || (isDivider(e) && parts.includes(e))) { if (lines[lines.length - 1].length) lines.push([]); } else if (out.has(e) && !isDivider(e)) lines[lines.length - 1].push(e);
    }
    panel.append(...lines.filter((l) => l.length).map((l) => el("div", { class: "tool-row" }, ...l)));
    trimDividers([...bar.children].flatMap((e) => (e === group ? [...group.children] : [e])).filter((e) => e !== more && e !== last) as HTMLElement[]);
    if (!panel.childElementCount) { close(); more.hidden = true; }
    roving.sync();
    if (focused instanceof HTMLElement && focused !== document.activeElement && (bar.contains(focused) || (panel.contains(focused) && !panel.hidden))) focused.focus({ preventScroll: true });
  };
  const again = () => { measured = ""; fit(); };
  const observer = new ResizeObserver(fit);
  observer.observe(bar);
  document.fonts?.addEventListener("loadingdone", again, { signal });
  return {
    fit,
    dispose: () => { abort.abort(); observer.disconnect(); panel.remove(); },
  };
}
