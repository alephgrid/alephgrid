// The slot at the right of the grid. It holds one panel at a time: opening a panel closes the
// one before it. The slot takes no room while empty, and the grid (a flexible neighbour that
// watches its own size) gives way when a panel opens.

import { icon } from "../icons";
import { stored, store } from "../storage";
import { el, placeToast, pointerDrag } from "../ui";

interface PanelOptions {
  title: string;
  /** Pixels; the default is the token --panel-w. */
  width?: number;
  /** `replaced`: another panel takes its place, so the focus is that one's to give. */
  onClose?: (replaced: boolean) => void;
}

export class RightPanel {
  /** `display: contents`: the panel itself is the flex item beside the grid. */
  readonly el = el("div", { class: "right-slot" });
  private replacing = false;
  private current: { id: string; node: HTMLElement; close: (replaced: boolean) => void } | null = null;

  /** The id of the open panel. */
  get openId(): string | null { return this.current?.id ?? null; }

  /** Open a panel with the shell's own header; `render` fills its body. Opening the panel that
   *  is already open closes it. */
  open(id: string, o: PanelOptions, render: (body: HTMLElement, close: () => void) => void): void {
    if (this.current?.id === id) { this.close(id); return; }
    const close = () => this.close(id);
    const body = el("div", { class: "right-panel-body" });
    const node = el("aside", { class: "right-panel", "data-panel": id, "aria-label": o.title, style: o.width ? `flex-basis:${o.width}px` : false },
      el("header", { class: "right-panel-head" }, el("h2", {}, o.title),
        el("button", { class: "icon-btn", type: "button", "aria-label": `Close ${o.title}`, title: "Close (Esc)", onclick: close }, icon("x"))),
      body);
    node.addEventListener("keydown", (e) => { if (e.key === "Escape" && !e.defaultPrevented) { e.preventDefault(); close(); } });
    this.mount(id, node, () => { this.release(id); o.onClose?.(this.replacing); });
    render(body, close);
  }

  /** Show a panel that draws its own header. `close` closes it; it is told whether
   *  another one takes its place. */
  mount(id: string, node: HTMLElement, close: (replaced: boolean) => void): void {
    const before = this.current;
    if (before && before.id !== id) {
      this.replacing = true;
      try { before.close(true); } finally { this.replacing = false; }
    }
    this.current = { id, node, close };
    this.el.replaceChildren(node);
    placeToast();
  }

  /** Another name for the open panel. */
  retitle(id: string, title: string): void {
    if (this.current?.id !== id) return;
    const { node } = this.current;
    node.setAttribute("aria-label", title);
    const head = node.querySelector("h2");
    if (head) head.textContent = title;
    node.querySelector(".right-panel-head .icon-btn")?.setAttribute("aria-label", `Close ${title}`);
  }

  close(id: string): void {
    if (this.current?.id === id) this.current.close(false);
  }

  /** The panel closed itself: empty the slot. */
  release(id: string): void {
    if (this.current?.id !== id) return;
    this.current.node.remove();
    this.current = null;
    placeToast();
  }
}

const MIN_WIDTH = 280, MAX_WIDTH = 560;

/** The left edge of a panel in the slot: drag it, or use the arrow keys, to make the panel wider
 *  or narrower. The width is kept under `key`. */
export function panelEdge(panel: HTMLElement, key: string, label: string): HTMLElement {
  const edge = el("div", { class: "right-panel-edge", role: "separator", tabindex: "0", "aria-orientation": "vertical", "aria-label": label, "aria-valuemin": String(MIN_WIDTH), "aria-valuemax": String(MAX_WIDTH), title: "Drag, or use the arrow keys, to resize" });
  let width = Number(stored(key)) || 340;
  const set = (w: number, keep = true) => {
    // The grid keeps some room beside the panel.
    width = Math.round(Math.max(MIN_WIDTH, Math.min(MAX_WIDTH, innerWidth - 360, w)));
    panel.style.setProperty("--panel-w", `${width}px`);
    edge.setAttribute("aria-valuenow", String(width));
    if (keep) store(key, String(width));
  };
  edge.addEventListener("keydown", (e) => {
    const to = { ArrowLeft: width + 20, ArrowRight: width - 20, Home: MIN_WIDTH, End: MAX_WIDTH }[e.key];
    if (to !== undefined) { e.preventDefault(); set(to); }
  });
  edge.addEventListener("pointerdown", (e) => pointerDrag(edge, e, (m) => set(panel.getBoundingClientRect().right - m.clientX)));
  set(width, false);
  return edge;
}
