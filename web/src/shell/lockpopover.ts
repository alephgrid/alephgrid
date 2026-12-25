// Typing where nothing can be typed: the same quiet popover at the cell that a read-only Table
// has. It says why, and offers only what this person may do next.
import { icon } from "../icons";
import { closeMenu, el } from "../ui";

export interface LockReason { title: string; text: string; /** What can be done about it; the first is the usual one. */ actions: { label: string; run: () => void }[] }

let shut: ((refocus: boolean) => void) | null = null;

export function lockPopover(why: LockReason, cell: { left: number; top: number; bottom: number }, done: () => void): void {
  const id = `lock@${Math.round(cell.left)},${Math.round(cell.top)}`;
  if (document.querySelector<HTMLElement>(".source-popover")?.dataset.at === id) return;
  closeMenu();
  shut?.(false);
  const abort = new AbortController(), { signal } = abort;
  const close = shut = (refocus: boolean) => {
    if (signal.aborted) return;
    abort.abort();
    box.remove();
    if (shut === close) shut = null;
    if (refocus) done();
  };
  const box = el("div", { class: "source-popover source-explain lock-popover", role: "status", "data-at": id },
    el("button", { class: "icon-btn", type: "button", "aria-label": "Close", title: "Close", onclick: () => close(true) }, icon("x")),
    el("h3", {}, icon("lock"), why.title),
    el("p", {}, why.text),
    why.actions.length ? el("div", { class: "source-actions" }, ...why.actions.map((a) => el("button", { class: "btn btn-small", type: "button", onclick: () => { close(false); a.run(); } }, a.label))) : null);
  document.body.append(box);
  const { width, height } = box.getBoundingClientRect();
  box.style.left = `${Math.max(8, Math.min(cell.left, innerWidth - width - 8))}px`;
  box.style.top = `${cell.bottom + 6 + height > innerHeight - 8 ? Math.max(8, cell.top - 6 - height) : cell.bottom + 6}px`;
  document.addEventListener("pointerdown", (e) => { if (!box.contains(e.target as Node)) close(false); }, { capture: true, signal });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(true); }
    // The grid keeps the keyboard: another cell becomes the active one.
    else if (!box.contains(document.activeElement) && /^(Arrow|Tab|Enter|Page|Home|End)/.test(e.key)) close(false);
  }, { capture: true, signal });
  addEventListener("resize", () => close(false), { signal });
}
