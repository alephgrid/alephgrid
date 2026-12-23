// Typing into a locked cell: the same quiet popover at the cell that a read-only Table has. It
// says why, and offers Unlock only to someone who may.
import { icon } from "../icons";
import { closeMenu, el } from "../ui";

export interface LockReason { title: string; text: string; unlock: (() => void) | null }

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
    why.unlock && el("div", { class: "source-actions" }, el("button", { class: "btn btn-small", type: "button", onclick: () => { close(false); why.unlock!(); } }, "Unlock…")));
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
