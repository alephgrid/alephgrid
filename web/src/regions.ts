// F6 and Shift+F6 go from one part of the window to the next: the toolbar, the formula bar, the open find bar, the
// cells, the sheet tabs and the panel at the side. Tab alone takes a press for every column.

/** One part: where it is, and what takes the focus in it (its first control when left out). */
export interface Region { el: HTMLElement; focus?: () => void }

const first = (el: HTMLElement) => [...el.querySelectorAll<HTMLElement>("button, input, textarea, select, a[href], [tabindex]")]
  .find((x) => x.tabIndex >= 0 && !(x as HTMLButtonElement).disabled && x.offsetParent !== null);

/** Listen for the keys; `regions` in their order. Returns what stops it. */
export function regionKeys(regions: () => Region[]): () => void {
  const key = (e: KeyboardEvent) => {
    if (e.key !== "F6" || e.ctrlKey || e.metaKey || e.altKey || e.isComposing || document.querySelector("[aria-modal=true], .menu")) return;
    const all = regions().filter((r) => r.focus ? r.el.offsetParent !== null : !!first(r.el));
    if (!all.length) return;
    e.preventDefault();
    e.stopPropagation();
    // A part can stand within another one: the innermost is where the focus is.
    const within = all.filter((r) => r.el.contains(document.activeElement));
    const at = all.findIndex((r) => within.includes(r) && !within.some((x) => x !== r && r.el.contains(x.el))), step = e.shiftKey ? -1 : 1;
    const to = all[at < 0 ? (e.shiftKey ? all.length - 1 : 0) : (at + step + all.length) % all.length];
    if (to.focus) to.focus(); else first(to.el)?.focus();
  };
  // Before the cell editor, which keeps its keys to itself.
  document.addEventListener("keydown", key, true);
  return () => document.removeEventListener("keydown", key, true);
}
