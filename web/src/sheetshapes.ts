// Shapes, text boxes and icons on the open sheet. They stand in their own layer over the cells,
// which follows the grid's scroll and zoom, and go along with the rows and columns they stand on.
// `drawShape` draws one into any element, for the layer and for paper.
import { isLight } from "./contrast";
import { columnLetter } from "./format";
import { icon, type IconName } from "./icons";
import type { ShapeEdit, ShapeKind, SheetShape } from "./protocol";
import { swatchButton } from "./shell/dropdown";
import type { ImagesHost } from "./sheetimages";
import { el, formDialog, showMenu, toastError, type MenuItem } from "./ui";

const MIN = 8, MAX = 4000, MAX_COLUMN = 16_383, MAX_ROW = 1_048_575;
const SVG = "http://www.w3.org/2000/svg";
const EDGES = ["n", "ne", "e", "se", "s", "sw", "w", "nw"] as const;
const clamp = (n: number, low: number, high: number) => Math.min(Math.max(n, low), high);
const isLine = (s: Pick<SheetShape, "kind">) => s.kind === "line" || s.kind === "arrow";
const newId = () => `s-${crypto.randomUUID().slice(0, 18)}`;

export const SHAPE_NAMES: Record<ShapeKind, string> = {
  rectangle: "Rectangle", rounded: "Rounded rectangle", ellipse: "Ellipse", line: "Line", arrow: "Arrow", callout: "Callout", text: "Text box", icon: "Icon",
};

/** Each kind as a small drawing, for the menu that inserts it. */
export const SHAPE_ICONS: Record<ShapeKind, IconName> = {
  rectangle: "shapeRectangle", rounded: "shapeRounded", ellipse: "shapeEllipse", line: "shapeLine", arrow: "shapeArrow", callout: "shapeCallout", text: "shapeText", icon: "star",
};

/** Words for a shape that somebody listens to. */
const nameOf = (s: SheetShape) => s.alt || (s.text ? `${SHAPE_NAMES[s.kind]}: ${s.text.slice(0, 80)}` : `${s.kind === "icon" && s.icon ? iconLabel(s.icon) + " icon" : SHAPE_NAMES[s.kind]} on ${columnLetter(s.column)}${s.row + 1}`);
/** "arrowUp" as "Arrow up". */
export const iconLabel = (name: string): string => { const t = name.replace(/([A-Z])/g, (c) => ` ${c.toLowerCase()}`); return t[0].toUpperCase() + t.slice(1); };

const node = (name: string, attrs: Record<string, string | number>) => {
  const n = document.createElementNS(SVG, name);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, String(v));
  return n;
};

/** Draw a shape into `box`, filling it: the caller gives the box the shape's size times `zoom`,
 *  and its place. The box is turned here. */
export function drawShape(box: HTMLElement, s: SheetShape, zoom = 1): void {
  const w = s.width * zoom, h = s.height * zoom, t = (s.outline ? Math.max(s.thick, 0.5) : 0) * zoom;
  box.style.transform = s.turn ? `rotate(${s.turn}deg)` : "";
  const svg = node("svg", { width: "100%", height: "100%", "aria-hidden": "true", focusable: "false" }) as SVGSVGElement;
  svg.style.cssText = "position:absolute;inset:0;overflow:visible;pointer-events:none";
  const paint = { fill: s.fill ?? "none", stroke: s.outline ?? "none", "stroke-width": t, "stroke-linejoin": "round" };
  const inset = { x: t / 2, y: t / 2, width: Math.max(0, w - t), height: Math.max(0, h - t) };
  switch (s.kind) {
    case "ellipse": svg.append(node("ellipse", { cx: w / 2, cy: h / 2, rx: Math.max(0, w - t) / 2, ry: Math.max(0, h - t) / 2, ...paint })); break;
    case "line": case "arrow": {
      const x0 = s.flip_x ? w : 0, y0 = s.flip_y ? h : 0, x1 = w - x0, y1 = h - y0;
      const line = { fill: "none", stroke: s.outline ?? "currentColor", "stroke-width": Math.max(t, zoom), "stroke-linecap": "round", "stroke-linejoin": "round" };
      svg.append(node("path", { d: `M${x0} ${y0}L${x1} ${y1}`, ...line }));
      if (s.kind === "arrow") {
        const a = Math.atan2(y1 - y0, x1 - x0), size = Math.max(10, s.thick * 4.5) * zoom;
        const wing = (by: number) => `${x1 - size * Math.cos(a + by)} ${y1 - size * Math.sin(a + by)}`;
        svg.append(node("path", { d: `M${wing(0.45)}L${x1} ${y1}L${wing(-0.45)}`, ...line }));
      }
      break;
    }
    case "callout": {
      // The body fills the box; its point reaches out below, at the left.
      const a = t / 2, b = h - t / 2, r = w - t / 2;
      svg.append(node("path", { d: `M${a} ${a}H${r}V${b}H${w * 5 / 12}L${w * 0.2917} ${h * 1.125}L${w / 6} ${b}H${a}Z`, ...paint }));
      break;
    }
    case "icon": {
      const face = icon((s.icon ?? "star") as IconName, 24);
      face.setAttribute("width", "100%"); face.setAttribute("height", "100%");
      face.style.cssText = `position:absolute;inset:0;pointer-events:none;color:${s.outline ?? "var(--text)"}`;
      const size = Math.min(s.width, s.height) || 24, units = face.viewBox.baseVal.width;
      face.setAttribute("stroke-width", String(clamp((s.thick || 1.5) * units / size, 0.25, 4)));
      if (s.fill) svg.append(node("rect", { x: 0, y: 0, width: w, height: h, rx: 6 * zoom, fill: s.fill }));
      box.replaceChildren(svg, face);
      return;
    }
    default: svg.append(node("rect", { ...inset, rx: s.kind === "rounded" ? Math.min(w, h) / 6 : 0, ...paint }));
  }
  const words = isLine(s) || !s.text ? null : el("div", { class: "sheet-shape-text" }, s.text);
  if (words) Object.assign(words.style, textLook(s, zoom));
  box.replaceChildren(svg, ...(words ? [words] : []));
}

/** Text on a fill is dark or light, whichever reads better; without a fill it is the page's own. */
const inkOf = (s: SheetShape) => s.text_color ?? (s.fill ? (isLight(s.fill) ? "#111315" : "#FFFFFF") : "var(--text)");
const textLook = (s: SheetShape, zoom: number): Record<string, string> => ({
  color: inkOf(s), fontSize: `${(s.text_size || 13) * zoom}px`, fontWeight: s.bold ? "600" : "400", fontStyle: s.italic ? "italic" : "normal",
  textAlign: s.align, padding: `${6 * zoom}px ${8 * zoom}px`,
});

export class SheetShapesLayer {
  readonly el = el("div", { class: "sheet-images sheet-shapes" });
  private shapes: SheetShape[] = [];
  private nodes = new Map<string, { box: HTMLElement; art: HTMLElement; drawn: string }>();
  private picked = new Set<string>();
  private sheet = 0;
  private seq = 0;
  /** Changes on their way: sent one after the other, the way they were made. */
  private waiting = 0;
  private sent: Promise<unknown> = Promise.resolve();
  private busy = false;
  private typing: { id: string; area: HTMLTextAreaElement } | null = null;
  /** Moves by key are saved together, a moment after the last one. */
  private later = 0;
  private moved = new Set<string>();
  private bar: HTMLElement;
  private looks: { fill: ReturnType<typeof swatchButton>; outline: ReturnType<typeof swatchButton>; widths: HTMLElement; ink: ReturnType<typeof swatchButton>; text: HTMLButtonElement };
  private gone = new AbortController();

  constructor(private host: ImagesHost) {
    const first = () => this.selected[0];
    const menu = (label: string, items: () => MenuItem[]) => {
      const b: HTMLButtonElement = el("button", { class: "sheet-chart-edit", type: "button", "aria-haspopup": "menu", onclick: () => { const r = b.getBoundingClientRect(); showMenu(items(), r.left, r.bottom + 4, { label, above: r.top - 4 }); } }, label, icon("chevron", 12));
      return b;
    };
    this.looks = {
      fill: swatchButton({ label: "Fill of the shape", icon: "fillColor", none: "No fill", current: () => first()?.fill, pick: (c) => this.set((s) => { if (c) s.fill = c; else delete s.fill; }) }),
      outline: swatchButton({ label: "Outline of the shape", icon: "pencil", none: "No outline", current: () => first()?.outline, pick: (c) => this.set((s) => { if (c) { s.outline = c; s.thick ||= 1.5; } else if (!isLine(s)) delete s.outline; }) }),
      ink: swatchButton({ label: "Text color of the shape", icon: "textColor", none: "Automatic", current: () => first()?.text_color, pick: (c) => this.set((s) => { if (c) s.text_color = c; else delete s.text_color; }) }),
      widths: el("span", { class: "shape-widths", role: "group", "aria-label": "Outline width" }, ...([["Thin", 1], ["Medium", 2], ["Thick", 4]] as const).map(([name, n]) =>
        el("button", { class: "tool", type: "button", "data-thick": String(n), title: `${name} outline`, "aria-label": `${name} outline`, onclick: () => this.set((s) => { if (s.outline || isLine(s)) s.thick = n; }) }, el("span", { "aria-hidden": "true", style: `height:${n}px` })))),
      text: menu("Text", () => this.textItems()),
    };
    this.bar = el("div", { class: "sheet-chart-bar", role: "toolbar", "aria-label": "Shape tools", hidden: true },
      this.looks.fill, this.looks.outline, this.looks.widths, this.looks.ink, this.looks.text, menu("Arrange", () => this.arrangeItems()),
      el("button", { class: "sheet-chart-edit", type: "button", title: "Delete shape", "aria-label": "Delete shape", onclick: () => void this.remove() }, icon("trash")));
    this.bar.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.preventDefault(); this.nodes.get([...this.picked][0])?.box.focus({ preventScroll: true }); } });
    this.el.append(this.bar);
    this.el.addEventListener("wheel", (e) => { e.preventDefault(); this.host.wheel(e); }, { passive: false });
    document.addEventListener("pointerdown", (e) => {
      const t = e.target as Element;
      if (this.picked.size && !this.el.contains(t) && !t.closest?.(".backdrop, .menu, [role=menu], [role=dialog]")) this.select([]);
    }, { capture: true, signal: this.gone.signal });
  }

  dispose(): void { this.gone.abort(); clearTimeout(this.later); }

  get selected(): SheetShape[] { return this.shapes.filter((s) => this.picked.has(s.shape)); }

  async load(sheet: number): Promise<void> {
    const mine = ++this.seq;
    try {
      const list = await this.host.rpc.call("sheet_shapes", { sheet });
      if (mine !== this.seq || this.busy || this.typing || this.later || this.waiting) return;
      this.sheet = sheet;
      this.show(list);
    } catch { /* they stay as they were */ }
  }

  clear(): void { this.flush(); this.seq++; this.stopTyping(true); this.select([]); this.show([]); }

  private show(list: SheetShape[]): void {
    this.shapes = list;
    const here = new Set(list.map((s) => s.shape));
    for (const [id, n] of this.nodes) if (!here.has(id)) { n.box.remove(); this.nodes.delete(id); }
    for (const s of list) if (!this.nodes.has(s.shape)) this.build(s.shape);
    if ([...this.picked].some((id) => !here.has(id))) this.select([...this.picked].filter((id) => here.has(id)));
    this.position();
  }

  private build(id: string): void {
    const art = el("div", { class: "sheet-shape-art", role: "img" });
    const box = el("div", { class: "sheet-image sheet-shape", role: "group", "aria-roledescription": "shape", tabindex: "0" }, art);
    this.bar.before(box);
    this.nodes.set(id, { box, art, drawn: "" });
    box.addEventListener("focus", () => { if (!this.picked.has(id)) this.select([id]); });
    box.addEventListener("dblclick", () => this.type(id));
    box.addEventListener("keydown", (e) => { if (e.target === box) this.key(e, id); });
    box.addEventListener("contextmenu", (e) => { if (this.host.locked()) return; e.preventDefault(); e.stopPropagation(); if (!this.picked.has(id)) this.select([id]); showMenu(this.arrangeItems(), e.clientX, e.clientY, { label: "Shape actions" }); });
    box.addEventListener("pointerdown", (e) => {
      if (e.button !== 0 || this.typing?.id === id) return;
      e.preventDefault();
      const edge = (e.target as HTMLElement).dataset.edge ?? "", many = e.shiftKey || e.metaKey || e.ctrlKey;
      if (many && !edge) this.select(this.picked.has(id) ? [...this.picked].filter((x) => !this.family(id).includes(x)) : [...this.picked, id]);
      else if (!this.picked.has(id)) this.select([id]);
      box.focus({ preventScroll: true });
      if (this.host.locked()) return;
      if (edge) this.pull(e, id, edge); else if (this.picked.has(id)) this.drag(e);
    });
  }

  /** The shapes of a group, or the one alone. */
  private family(id: string): string[] {
    const group = this.shapes.find((s) => s.shape === id)?.group;
    return group ? this.shapes.filter((s) => s.group === group).map((s) => s.shape) : [id];
  }

  select(ids: string[]): void {
    this.flush();
    if (this.typing && !ids.includes(this.typing.id)) this.stopTyping(true);
    this.picked = new Set(ids.flatMap((id) => this.family(id)));
    const one = this.picked.size === 1 ? this.selected[0] : undefined, free = !this.host.locked();
    for (const [id, n] of this.nodes) {
      n.box.classList.toggle("selected", this.picked.has(id));
      n.box.querySelectorAll(".sheet-chart-handle").forEach((h) => h.remove());
      if (!one || one.shape !== id || !free) continue;
      n.box.append(...(isLine(one) ? ["start", "end"] : [...EDGES, "turn"]).map((e) => el("span", { class: `sheet-chart-handle at-${e}`, "data-edge": e, "aria-hidden": "true" })));
    }
    this.bar.hidden = !this.picked.size || !free;
    this.position();
  }

  /** Follow the grid's scroll and zoom, and draw what changed. */
  position(): void {
    const o = this.host.bodyOrigin(), z = this.host.zoom();
    Object.assign(this.el.style, { left: `${o.x}px`, top: `${o.y}px` });
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    this.shapes.forEach((s, i) => {
      const n = this.nodes.get(s.shape);
      if (!n) return;
      const b = this.host.cellBox(s.row, s.column), x = b.x - o.x + s.dx * z, y = b.y - o.y + s.dy * z, w = s.width * z, h = s.height * z;
      Object.assign(n.box.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px`, zIndex: String(i + 1) });
      const face = `${z}:${JSON.stringify([s.kind, s.width, s.height, s.turn, s.flip_x, s.flip_y, s.fill, s.outline, s.thick, s.text, s.text_color, s.text_size, s.bold, s.italic, s.align, s.icon])}`;
      if (n.drawn !== face) {
        n.drawn = face;
        // The frame turns with its handles; the art fills it.
        drawShape(n.art, s, z);
        n.art.style.transform = "";
        n.box.style.transform = s.turn ? `rotate(${s.turn}deg)` : "";
      }
      n.box.setAttribute("aria-label", nameOf(s));
      n.art.setAttribute("aria-label", nameOf(s));
      for (const [edge, flipX, flipY] of [["start", s.flip_x, s.flip_y], ["end", !s.flip_x, !s.flip_y]] as const) {
        const handle = isLine(s) ? n.box.querySelector<HTMLElement>(`.at-${edge}`) : null;
        if (handle) Object.assign(handle.style, { left: flipX ? "100%" : "0", top: flipY ? "100%" : "0" });
      }
      // On a column the grid does not show yet.
      n.box.hidden = !Number.isFinite(x);
      if (this.picked.has(s.shape) && !n.box.hidden) { x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x + w); y1 = Math.max(y1, y + h); }
    });
    if (!this.picked.size || this.bar.hidden) return;
    const some = this.selected, words = some.some((s) => !isLine(s) && s.kind !== "icon");
    this.looks.fill.setColor(some[0]?.fill); this.looks.outline.setColor(some[0]?.outline); this.looks.ink.setColor(some[0]?.text_color);
    this.looks.fill.hidden = some.every(isLine);
    this.looks.widths.hidden = !some.some((s) => s.outline || isLine(s));
    for (const b of this.looks.widths.children as unknown as Iterable<HTMLElement>) b.setAttribute("aria-pressed", String(some.every((s) => Math.round(s.thick) === Number(b.dataset.thick))));
    this.looks.ink.hidden = this.looks.text.hidden = !words;
    const W = this.el.clientWidth, H = this.el.clientHeight, tall = this.bar.offsetHeight;
    // The handle that turns a shape stands over it.
    const over = y0 - tall - 32;
    this.bar.style.visibility = x1 < 0 || y1 < 0 || x0 > W || y0 > H ? "hidden" : "";
    this.bar.style.left = `${clamp(x0, 4, Math.max(4, W - this.bar.offsetWidth - 4))}px`;
    this.bar.style.top = `${clamp(over >= 4 ? over : y1 + 14, 4, Math.max(4, H - tall - 4))}px`;
  }

  // Where a shape stands, in grid pixels from its anchor cell.

  /** Move a shape by (dx, dy) grid pixels: it stands on the cell its corner is over. */
  private shift(s: SheetShape, dx: number, dy: number): void {
    const z = this.host.zoom();
    const walk = (at: number, off: number, last: number, size: (i: number) => number, shown: (i: number) => boolean): [number, number] => {
      while (off < 0 && at > 0) off += size(--at);
      // Not past the lines the grid shows.
      for (let n; off >= (n = size(at)) && at < last && shown(at + 1); at++) off -= n;
      return [at, clamp(Math.round(off), 0, MAX)];
    };
    [s.column, s.dx] = walk(s.column, s.dx + dx, MAX_COLUMN, (c) => this.host.cellBox(s.row, c).w / z, (c) => this.host.cellBox(s.row, c).w > 0 || Number.isFinite(this.host.cellBox(s.row, c + 1).x));
    [s.row, s.dy] = walk(s.row, s.dy + dy, MAX_ROW, (r) => this.host.cellBox(r, s.column).h / z, () => true);
  }

  /** The box of a shape on the sheet, in grid pixels, from the first cell on the screen. */
  private place(s: SheetShape): { x: number; y: number } {
    const z = this.host.zoom(), b = this.host.cellBox(s.row, s.column);
    return { x: b.x / z + s.dx, y: b.y / z + s.dy };
  }

  // Saving.

  private async send(edit: Partial<ShapeEdit>): Promise<boolean> {
    const { sheet } = this, body = structuredClone({ put: [], remove: [], order: [], ...edit });
    this.waiting++;
    const mine = this.sent.then(() => this.host.rpc.call("sheet_shapes_edit", { sheet, edit: body }));
    this.sent = mine.catch(() => {});
    try {
      const list = await mine;
      this.waiting--;
      if (this.sheet === sheet && !this.busy && !this.typing && !this.later && !this.waiting) { this.seq++; this.show(list); }
      return true;
    } catch (e) { this.waiting--; toastError(e); void this.load(sheet); return false; }
  }

  private flush(): void {
    if (!this.later) return;
    clearTimeout(this.later);
    this.later = 0;
    const put = this.shapes.filter((s) => this.moved.has(s.shape));
    this.moved.clear();
    if (put.length) void this.send({ put });
  }

  private soon(): void {
    for (const id of this.picked) this.moved.add(id);
    clearTimeout(this.later);
    this.later = window.setTimeout(() => this.flush(), 500);
    this.position();
  }

  /** Change every selected shape, as one step. */
  private set(change: (s: SheetShape) => void): void {
    this.flush();
    const some = this.selected;
    if (!some.length || this.host.locked()) return;
    some.forEach(change);
    this.position();
    some.forEach((s) => this.fit(s));
    void this.send({ put: some });
  }

  /** A text box is at least as tall as its text. `area` is where it is being written. */
  private fit(s: SheetShape, area?: HTMLTextAreaElement): void {
    const words = area ?? this.nodes.get(s.shape)?.art.querySelector<HTMLElement>(".sheet-shape-text");
    if (s.kind !== "text" || !words) return;
    // Measured without a height, or it never says less than it has.
    if (area) area.style.height = "0";
    const tall = Math.ceil(words.scrollHeight / this.host.zoom());
    if (area) area.style.height = "";
    if (tall <= s.height + 1) return;
    s.height = Math.min(tall, MAX);
    this.position();
  }

  // Keys.

  private key(e: KeyboardEvent, id: string): void {
    const step = { ArrowUp: [0, -1], ArrowDown: [0, 1], ArrowLeft: [-1, 0], ArrowRight: [1, 0] }[e.key], mod = e.metaKey || e.ctrlKey, some = this.selected;
    if (e.key === "Escape") { this.select([]); this.host.leave(); }
    else if (mod && e.key.toLowerCase() === "a") this.select(this.shapes.map((s) => s.shape));
    else if (this.host.locked()) return;
    else if (step && e.altKey && step[0]) { for (const s of some) if (!isLine(s)) s.turn = (s.turn + step[0] * 15 + 360) % 360; this.soon(); }
    else if (step && e.shiftKey) { for (const s of some) this.grow(s, step[0] * 8, step[1] * 8); this.soon(); }
    else if (step) { const by = mod ? 1 : 8; for (const s of some) this.shift(s, step[0] * by, step[1] * by); this.soon(); }
    else if (e.key === "Enter" || e.key === "F2") this.type(id);
    else if (e.key === "Delete" || e.key === "Backspace") void this.remove();
    else if (mod && e.key.toLowerCase() === "d") void this.duplicate();
    else if (mod && e.key.toLowerCase() === "g") this.group(!e.shiftKey);
    else if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) { const r = this.nodes.get(id)!.box.getBoundingClientRect(); showMenu(this.arrangeItems(), r.left, r.bottom, { label: "Shape actions" }); }
    else return;
    e.preventDefault(); e.stopPropagation();
  }

  private grow(s: SheetShape, dw: number, dh: number): void {
    const low = isLine(s) ? 0 : MIN;
    s.width = clamp(s.width + dw, low, MAX); s.height = clamp(s.height + dh, low, MAX);
    if (isLine(s) && Math.max(s.width, s.height) < MIN) s.width = MIN;
  }

  // The pointer.

  /** Follow the pointer until it is let go. Escape puts the shapes back. */
  private follow(e: PointerEvent, move: (dx: number, dy: number, m: PointerEvent) => void): void {
    const abort = new AbortController(), { signal } = abort, z = this.host.zoom(), before = structuredClone(this.shapes), some = this.selected;
    let on = false;
    window.addEventListener("pointermove", (m) => {
      const dx = m.clientX - e.clientX, dy = m.clientY - e.clientY;
      if (!on && Math.hypot(dx, dy) < 4) return;
      on = this.busy = true;
      move(dx / z, dy / z, m);
      this.position();
    }, { signal });
    const end = (keep: boolean) => {
      abort.abort();
      this.busy = false;
      if (!on) return;
      if (keep) { some.forEach((s) => this.fit(s)); void this.send({ put: some }); } else this.show(before);
    };
    window.addEventListener("pointerup", () => end(true), { signal });
    window.addEventListener("pointercancel", () => end(false), { signal });
    window.addEventListener("keydown", (k) => { if (k.key === "Escape") { k.preventDefault(); k.stopPropagation(); end(false); } }, { signal, capture: true });
  }

  private drag(e: PointerEvent): void {
    this.flush();
    const some = this.selected, from = structuredClone(some);
    this.follow(e, (dx, dy, m) => {
      // Shift keeps it on one line, across or down.
      const across = Math.abs(dx) > Math.abs(dy);
      some.forEach((s, i) => { Object.assign(s, from[i]); this.shift(s, m.shiftKey && !across ? 0 : dx, m.shiftKey && across ? 0 : dy); });
    });
  }

  private pull(e: PointerEvent, id: string, edge: string): void {
    this.flush();
    const s = this.shapes.find((x) => x.shape === id)!, from = { ...s }, box = this.nodes.get(id)!.box.getBoundingClientRect();
    if (edge === "turn") {
      const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
      this.follow(e, (_x, _y, m) => { const a = (Math.atan2(m.clientY - cy, m.clientX - cx) * 180) / Math.PI + 90; s.turn = ((m.shiftKey ? Math.round(a / 15) * 15 : Math.round(a)) + 360) % 360; });
      return;
    }
    const a = (from.turn * Math.PI) / 180, cos = Math.cos(a), sin = Math.sin(a);
    if (edge === "start" || edge === "end") {
      // The ends as they stand, with the turn worked in: from here on the line has none.
      const at = (right: boolean, low: boolean) => { const x = right ? from.width / 2 : -from.width / 2, y = low ? from.height / 2 : -from.height / 2; return { x: from.width / 2 + x * cos - y * sin, y: from.height / 2 + x * sin + y * cos }; };
      const start = at(from.flip_x, from.flip_y), end = at(!from.flip_x, !from.flip_y);
      this.follow(e, (dx, dy, m) => {
        const still = edge === "start" ? end : start, was = edge === "start" ? start : end, to = { x: was.x + dx, y: was.y + dy };
        // Shift keeps the line flat or upright.
        if (m.shiftKey) { if (Math.abs(to.x - still.x) > Math.abs(to.y - still.y)) to.y = still.y; else to.x = still.x; }
        const [p, q] = edge === "start" ? [to, still] : [still, to], width = Math.round(Math.abs(p.x - q.x)), height = Math.round(Math.abs(p.y - q.y));
        if (Math.max(width, height) < MIN || Math.max(width, height) > MAX) return;
        Object.assign(s, from, { turn: 0, width, height, flip_x: p.x > q.x, flip_y: p.y > q.y });
        this.shift(s, Math.min(p.x, q.x), Math.min(p.y, q.y));
      });
      return;
    }
    const west = edge.includes("w") ? -1 : edge.includes("e") ? 1 : 0, north = edge.includes("n") ? -1 : edge.includes("s") ? 1 : 0;
    this.follow(e, (dx, dy, m) => {
      // The pull along the shape's own sides; the side across from it stays where it is.
      let width = clamp(from.width + west * (dx * cos + dy * sin), MIN, MAX), height = clamp(from.height + north * (dy * cos - dx * sin), MIN, MAX);
      if (west && north && (m.shiftKey || s.kind === "icon")) { const by = Math.max(width / from.width, height / from.height); width = clamp(from.width * by, MIN, MAX); height = clamp(from.height * by, MIN, MAX); }
      width = Math.round(width); height = Math.round(height);
      const mx = (west * (width - from.width)) / 2, my = (north * (height - from.height)) / 2;
      Object.assign(s, from, { width, height });
      this.shift(s, (from.width - width) / 2 + mx * cos - my * sin, (from.height - height) / 2 + mx * sin + my * cos);
    });
  }

  // Text.

  /** Write in a shape, in place. */
  private type(id: string): void {
    const s = this.shapes.find((x) => x.shape === id), n = this.nodes.get(id);
    if (!s || !n || this.host.locked()) return;
    if (isLine(s) || s.kind === "icon") { void this.describe(); return; }
    this.flush();
    this.select([id]);
    // A group is selected as one, and the words go into the shape that was pressed.
    const area = el("textarea", { class: "sheet-shape-edit", "aria-label": "Text of the shape", maxlength: "2000", spellcheck: "true" }, s.text) as HTMLTextAreaElement;
    Object.assign(area.style, textLook(s, this.host.zoom()));
    n.box.classList.add("typing");
    n.box.append(area);
    this.typing = { id, area };
    area.addEventListener("pointerdown", (e) => e.stopPropagation());
    area.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Escape" || (e.key === "Enter" && (e.metaKey || e.ctrlKey))) { e.preventDefault(); this.stopTyping(true); n.box.focus({ preventScroll: true }); }
    });
    area.addEventListener("input", () => this.fit(s, area));
    area.addEventListener("blur", () => this.stopTyping(true));
    area.focus({ preventScroll: true });
    area.select();
  }

  private stopTyping(keep: boolean): void {
    const t = this.typing;
    if (!t) return;
    this.typing = null;
    const s = this.shapes.find((x) => x.shape === t.id), text = t.area.value.slice(0, 2000);
    this.nodes.get(t.id)?.box.classList.remove("typing");
    t.area.remove();
    if (!s || !keep || text === s.text) return;
    s.text = text;
    this.position();
    this.fit(s);
    void this.send({ put: [s] });
  }

  private async describe(): Promise<void> {
    const [s] = this.selected;
    if (!s) return;
    const v = await formDialog("Description", [{ name: "alt", label: "What the shape shows", value: s.alt, hint: "Read aloud to people who cannot see it." }], "Save", undefined, { parts: [] });
    if (v) this.set((x) => { if (x.shape === s.shape) x.alt = v.alt.trim().slice(0, 500); });
    this.nodes.get(s.shape)?.box.focus({ preventScroll: true });
  }

  private textItems(): MenuItem[] {
    const s = this.selected.find((x) => !isLine(x)) ?? this.selected[0], size = s.text_size || 13;
    return [
      { label: "Edit text", hint: "Enter", action: () => this.type(s.shape) },
      "sep",
      { label: "Bold", icon: s.bold ? undefined : "bold", checked: s.bold, action: () => this.set((x) => { x.bold = !s.bold; }) },
      { label: "Italic", icon: s.italic ? undefined : "italic", checked: s.italic, action: () => this.set((x) => { x.italic = !s.italic; }) },
      "sep",
      ...(["left", "center", "right"] as const).map((a): MenuItem => ({ label: `Align text ${a}`, checked: s.align === a, action: () => this.set((x) => { x.align = a; }) })),
      "sep",
      ...[10, 13, 16, 20, 28, 40].map((n): MenuItem => ({ label: `${n} pixels`, checked: size === n, action: () => this.set((x) => { x.text_size = n; }) })),
    ];
  }

  // Order, groups and places.

  private arrangeItems(): MenuItem[] {
    const some = this.selected, n = some.length, few = (least: number) => n < least && `Select ${least} shapes`;
    const grouped = some.some((s) => s.group);
    // What only works on several shapes is offered when there are several.
    return [
      { label: "Bring to front", action: () => this.reorder("front") },
      { label: "Bring forward", action: () => this.reorder("up") },
      { label: "Send backward", action: () => this.reorder("down") },
      { label: "Send to back", action: () => this.reorder("back") },
      "sep",
      ...(n > 1 ? [{ label: "Group", hint: "⌘G", action: () => this.group(true) }] : []),
      ...(grouped ? [{ label: "Ungroup", hint: "⇧⌘G", action: () => this.group(false) }] : []),
      { label: "Select all shapes", hint: "⌘A", action: () => { this.select(this.shapes.map((s) => s.shape)); this.focusFirst(); } },
      "sep",
      ...(n < 2 ? [] : [...([["Align left", "x", 0], ["Align centers", "x", 0.5], ["Align right", "x", 1], ["Align top", "y", 0], ["Align middles", "y", 0.5], ["Align bottom", "y", 1]] as const)
        .map(([label, axis, at]): MenuItem => ({ label, action: () => this.align(axis, at) })),
      { label: "Distribute across", disabled: few(3), action: () => this.distribute("x") },
      { label: "Distribute down", disabled: few(3), action: () => this.distribute("y") },
      "sep" as const]),
      ...(some.every(isLine) ? [] : [{ label: "Rotate 90° right", action: () => this.set((s) => { if (!isLine(s)) s.turn = (s.turn + 90) % 360; }) }]),
      ...(n === 1 ? [{ label: "Description…", action: () => void this.describe() }] : []),
      { label: "Duplicate", hint: "⌘D", action: () => void this.duplicate() },
      { label: "Delete", icon: "trash", danger: true, action: () => void this.remove() },
    ];
  }

  private focusFirst(): void { this.nodes.get([...this.picked][0])?.box.focus({ preventScroll: true }); }

  private reorder(to: "front" | "back" | "up" | "down"): void {
    this.flush();
    const ids = this.shapes.map((s) => s.shape), mine = ids.filter((id) => this.picked.has(id)), rest = ids.filter((id) => !this.picked.has(id));
    let order: string[];
    if (to === "front") order = [...rest, ...mine];
    else if (to === "back") order = [...mine, ...rest];
    else {
      // Past the next one that is not selected.
      const edge = to === "up" ? ids.lastIndexOf(mine[mine.length - 1]) : ids.indexOf(mine[0]);
      const below = rest.filter((id) => ids.indexOf(id) < edge).length;
      const at = clamp(to === "up" ? below + 1 : below - 1, 0, rest.length);
      order = [...rest.slice(0, at), ...mine, ...rest.slice(at)];
    }
    if (order.join() === ids.join()) return;
    this.shapes.sort((a, b) => order.indexOf(a.shape) - order.indexOf(b.shape));
    this.position();
    void this.send({ order });
  }

  private group(on: boolean): void {
    if (on && this.picked.size < 2) return;
    const id = newId();
    this.set((s) => { if (on) s.group = id; else delete s.group; });
    this.focusFirst();
  }

  /** What moves as one: the shapes of a group together, others alone. */
  private units(): { of: SheetShape[]; x: number; y: number; w: number; h: number }[] {
    const by = new Map<string, SheetShape[]>();
    for (const s of this.selected) { const k = s.group ?? s.shape; by.set(k, [...(by.get(k) ?? []), s]); }
    // One group alone: its own shapes are lined up.
    const sets = by.size === 1 ? this.selected.map((s) => [s]) : [...by.values()];
    return sets.map((of) => {
      const at = of.map((s) => this.place(s)), x = Math.min(...at.map((p) => p.x)), y = Math.min(...at.map((p) => p.y));
      return { of, x, y, w: Math.max(...at.map((p, i) => p.x + of[i].width)) - x, h: Math.max(...at.map((p, i) => p.y + of[i].height)) - y };
    });
  }

  private align(axis: "x" | "y", at: number): void {
    const size = axis === "x" ? "w" : "h", units = this.units();
    const low = Math.min(...units.map((u) => u[axis])), high = Math.max(...units.map((u) => u[axis] + u[size]));
    this.moveUnits(units.map((u) => low + (high - low) * at - u[size] * at - u[axis]), units, axis);
  }

  /** The same gap between each two, from the first to the last. */
  private distribute(axis: "x" | "y"): void {
    const size = axis === "x" ? "w" : "h", units = this.units().sort((a, b) => a[axis] - b[axis]), last = units[units.length - 1];
    const gap = (last[axis] - units[0][axis] - units.slice(0, -1).reduce((n, u) => n + u[size], 0)) / Math.max(1, units.length - 1);
    let to = units[0][axis];
    this.moveUnits(units.map((u) => { const by = to - u[axis]; to += u[size] + gap; return by; }), units, axis);
  }

  private moveUnits(by: number[], units: { of: SheetShape[] }[], axis: "x" | "y"): void {
    const how = new Map(units.flatMap((u, i) => u.of.map((s) => [s.shape, by[i]] as const)));
    this.set((s) => this.shift(s, axis === "x" ? how.get(s.shape)! : 0, axis === "y" ? how.get(s.shape)! : 0));
  }

  private async duplicate(): Promise<void> {
    if (this.host.locked()) return;
    this.flush();
    const groups = new Map<string, string>();
    const put = this.selected.map((s) => {
      const copy = { ...s, shape: newId() };
      if (s.group) { if (!groups.has(s.group)) groups.set(s.group, newId()); copy.group = groups.get(s.group); }
      this.shift(copy, 16, 16);
      return copy;
    });
    if (put.length && await this.send({ put })) { this.select(put.map((s) => s.shape)); this.focusFirst(); }
  }

  private async remove(): Promise<void> {
    if (this.host.locked()) return;
    this.flush();
    const remove = [...this.picked];
    if (!remove.length || !await this.send({ remove })) return;
    this.select([]);
    this.host.leave();
  }

  /** Put a new shape on the active cell and select it; a text box is ready to be written in. */
  async add(sheet: number, kind: ShapeKind, iconName?: IconName): Promise<void> {
    const { r: row, c: column } = this.host.active();
    const line = kind === "line" || kind === "arrow", small = kind === "icon";
    const s: SheetShape = {
      shape: newId(), kind, row, column, dx: 0, dy: 0, width: small ? 48 : kind === "ellipse" ? 140 : 160, height: small ? 48 : line ? 0 : kind === "text" ? 40 : 80,
      turn: 0, flip_x: false, flip_y: false, thick: line ? 2 : 1.5, text: "", text_size: 0, bold: false, italic: false, align: kind === "text" ? "left" : "center", alt: "",
      ...(small ? { icon: iconName } : line ? { outline: "#5C6268" } : kind === "text" ? {} : { fill: "#D5EFE4", outline: "#047857" }),
    };
    if (line) { s.height = 60; this.shift(s, 8, 8); }
    this.sheet = sheet;
    this.seq++;
    // It is there at once, and what is typed next goes into it: the server may take a moment.
    this.show([...this.shapes, s]);
    const saved = this.send({ put: [s] });
    this.select([s.shape]);
    this.host.show(row, column);
    this.position();
    this.focusFirst();
    if (kind === "text") this.type(s.shape);
    if (await saved) return;
    if (this.typing?.id === s.shape) this.stopTyping(false);
    void this.load(sheet);
  }
}

/** The icons to put on a sheet, by kind, each with the words it is found and read by. */
export const SHEET_ICONS: [string, [IconName, string][]][] = [
  ["Status", [["check", "Check mark"], ["x", "Cross mark"], ["checkCircle", "Check mark in a circle"], ["crossCircle", "Cross mark in a circle"], ["warning", "Warning"], ["star", "Star"], ["heart", "Heart"], ["flag", "Flag"], ["clock", "Clock"], ["target", "Target"], ["lock", "Lock"], ["lockOpen", "Open lock"]]],
  ["Arrows", [["arrowUp", "Up arrow"], ["arrowDown", "Down arrow"], ["arrowLeft", "Left arrow"], ["arrowRight", "Right arrow"], ["arrowUpRight", "Up right arrow"], ["arrowDownRight", "Down right arrow"], ["refresh", "Circular arrows"], ["undo", "Back"], ["redo", "Again"]]],
  ["People", [["person", "Person"], ["people", "People"], ["mail", "Envelope, mail"], ["phone", "Phone"], ["comment", "Speech bubble"], ["home", "House, home"]]],
  ["Money", [["currency", "Currency"], ["coins", "Coins"], ["bankCard", "Bank card"], ["bank", "Bank"], ["cart", "Shopping cart"], ["tag", "Price tag"], ["percent", "Percent"], ["chart", "Chart"]]],
  ["Objects", [["calendar", "Calendar"], ["folder", "Folder"], ["file", "File, document"], ["pencil", "Pencil"], ["search", "Magnifying glass"], ["key", "Key"], ["box", "Box, package"], ["truck", "Truck, delivery"], ["plug", "Plug"], ["monitor", "Screen, computer"], ["database", "Database"], ["trash", "Bin, trash"], ["sun", "Sun"], ["moon", "Moon"]]],
];
