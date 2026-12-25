// Pictures on the open sheet: floating over the cells, or inside one. They stand in their own
// layer, which follows the grid's scroll and zoom. A picture is always a file somebody chose;
// nothing here loads an address.
import type { Rpc } from "./api";
import { columnLetter } from "./format";
import { icon } from "./icons";
import type { ImagePlace, SheetImage } from "./protocol";
import { el, formDialog, refusal, toast, toastError, wrong } from "./ui";

const MAX_BYTES = 5 << 20;
const MIN = 8, MAX = 4000;
const EDGES = ["n", "ne", "e", "se", "s", "sw", "w", "nw"] as const;
export const IMAGE_ACCEPT = ".png,.jpg,.jpeg,.gif,.webp";
export const isImage = (f: File): boolean => /^image\/(png|jpeg|gif|webp)$/.test(f.type);

const clamp = (n: number, low: number, high: number) => Math.min(Math.max(n, low), high);
const placeOf = (p: SheetImage): ImagePlace => ({ row: p.row, column: p.column, width: p.width, height: p.height, alt: p.alt, in_cell: p.in_cell });

export interface ImagesHost {
  rpc: Rpc;
  cellBox(r: number, c: number): { x: number; y: number; w: number; h: number };
  zoom(): number;
  bodyOrigin(): { x: number; y: number };
  cellAt(clientX: number, clientY: number): { r: number; c: number } | null;
  active(): { r: number; c: number };
  /** Scroll a cell into view. */
  show(r: number, c: number): void;
  locked(): boolean;
  wheel(e: WheelEvent): void;
  leave(): void;
}

export class SheetImagesLayer {
  readonly el = el("div", { class: "sheet-images" });
  private images: SheetImage[] = [];
  private nodes = new Map<string, { box: HTMLElement; img: HTMLImageElement; file: string }>();
  /** Files read before, as addresses of this page. */
  private files = new Map<string, Promise<string>>();
  private sheet = 0;
  private seq = 0;
  private picked: string | null = null;
  private bar: HTMLElement;
  private dragging = false;
  /** Just added: selected as soon as it is in the list, whichever reading of the list has it. */
  private wanted: string | null = null;

  private gone = new AbortController();
  dispose(): void { this.gone.abort(); }

  constructor(private host: ImagesHost) {
    const act = (name: string, face: Element | string, run: () => void) => el("button", { class: "sheet-chart-edit", type: "button", title: name, "aria-label": name, onclick: run }, face);
    this.bar = el("div", { class: "sheet-chart-bar", role: "toolbar", "aria-label": "Picture tools", hidden: true },
      act("Edit picture", "Edit", () => void this.edit()), act("Delete picture", icon("trash"), () => void this.remove()));
    this.el.append(this.bar);
    this.el.addEventListener("wheel", (e) => { e.preventDefault(); this.host.wheel(e); }, { passive: false });
    // A press outside the pictures ends the selection.
    document.addEventListener("pointerdown", (e) => { if (this.picked && !this.el.contains(e.target as Node) && !(e.target as Element).closest?.(".backdrop")) this.select(null); }, { capture: true, signal: this.gone.signal });
  }

  get selected(): SheetImage | null { return this.images.find((p) => p.image === this.picked) ?? null; }

  async load(sheet: number): Promise<void> {
    const mine = ++this.seq;
    try {
      const list = await this.host.rpc.call("sheet_images", { sheet });
      if (mine !== this.seq || this.dragging) return;
      this.sheet = sheet;
      this.show(list);
    } catch { /* they stay as they were */ }
  }

  clear(): void { this.seq++; this.select(null); this.show([]); }

  private show(list: SheetImage[]): void {
    this.images = list;
    for (const [id, n] of this.nodes) if (!list.some((p) => p.image === id && p.file === n.file)) { n.box.remove(); this.nodes.delete(id); }
    for (const p of list) if (!this.nodes.has(p.image)) this.build(p);
    if (this.picked && !this.selected) this.select(null);
    this.position();
    const added = this.wanted && this.nodes.get(this.wanted);
    if (added) { this.wanted = null; added.box.focus({ preventScroll: true }); }
  }

  private file(id: string): Promise<string> {
    let f = this.files.get(id);
    if (!f) {
      f = this.host.rpc.call("image_data", { file: id }).then((d) => URL.createObjectURL(new Blob([Uint8Array.from(atob(d.data), (c) => c.charCodeAt(0))], { type: `image/${d.kind}` })));
      f.catch(() => this.files.delete(id));
      this.files.set(id, f);
    }
    return f;
  }

  private build(p: SheetImage): void {
    const id = p.image, img = el("img", { alt: "", draggable: "false" }) as HTMLImageElement;
    const box = el("div", { class: "sheet-image", role: "group", "aria-roledescription": "picture", tabindex: "0" }, img, ...(this.host.locked() ? [] : EDGES.map((e) => el("span", { class: `sheet-chart-handle at-${e}`, "data-edge": e, "aria-hidden": "true" }))));
    this.bar.before(box);
    this.nodes.set(id, { box, img, file: p.file });
    this.file(p.file).then((url) => { img.src = url; }, () => { box.classList.add("missing"); });
    box.addEventListener("focus", () => this.select(id));
    box.addEventListener("dblclick", () => void this.edit());
    box.addEventListener("keydown", (e) => this.key(e));
    box.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      box.focus({ preventScroll: true });
      this.select(id);
      if (!this.host.locked()) this.drag(e, (e.target as HTMLElement).dataset.edge ?? "");
    });
  }

  /** Follow the grid's scroll and zoom. */
  position(): void {
    const o = this.host.bodyOrigin(), z = this.host.zoom();
    Object.assign(this.el.style, { left: `${o.x}px`, top: `${o.y}px` });
    for (const p of this.images) {
      const n = this.nodes.get(p.image);
      if (!n) continue;
      const b = this.host.cellBox(p.row, p.column), size = p.in_cell ? { w: Math.max(0, b.w - 4), h: Math.max(0, b.h - 4) } : { w: p.width * z, h: p.height * z }, pad = p.in_cell ? 2 : 0;
      Object.assign(n.box.style, { left: `${b.x - o.x + pad}px`, top: `${b.y - o.y + pad}px`, width: `${size.w}px`, height: `${size.h}px` });
      n.box.classList.toggle("in-cell", p.in_cell);
      // Said by the frame, which is what can be moved and sized; again on the picture itself.
      n.img.alt = p.alt;
      n.box.setAttribute("aria-label", p.alt || `Picture on ${columnLetter(p.column)}${p.row + 1}`);
    }
    const n = this.picked && this.nodes.get(this.picked);
    if (!n) return;
    const { offsetLeft: x, offsetTop: y, offsetWidth: w, offsetHeight: h } = n.box, W = this.el.clientWidth, H = this.el.clientHeight, tall = this.bar.offsetHeight;
    this.bar.style.visibility = x + w < 0 || y + h < 0 || x > W || y > H ? "hidden" : "";
    this.bar.style.left = `${clamp(x, 4, Math.max(4, W - this.bar.offsetWidth - 4))}px`;
    this.bar.style.top = `${clamp(y - tall - 8 >= 4 ? y - tall - 8 : y + h + 8, 4, Math.max(4, H - tall - 4))}px`;
  }

  select(id: string | null): void {
    if (this.picked) this.nodes.get(this.picked)?.box.classList.remove("selected");
    this.picked = id;
    if (id) this.nodes.get(id)?.box.classList.add("selected");
    this.bar.hidden = !id || this.host.locked();
    if (!id) return;
    this.position();
    // Picked while it is off the screen, as when it was just added: bring its corner, and as much
    // of the rest as there is room for, into view.
    const p = this.selected, n = this.nodes.get(id)?.box;
    if (!p || !n || !this.el.clientWidth) return;
    const { offsetLeft: x, offsetTop: y, offsetWidth: w, offsetHeight: h } = n, W = this.el.clientWidth, H = this.el.clientHeight;
    if (x + Math.min(w, 96) <= W && y + Math.min(h, 72) <= H && x + w >= 24 && y + h >= 24) return;
    const far = (span: number, along: "w" | "h", from: number) => {
      let at = from;
      for (let left = span; at < from + 200; at++) { const b = along === "w" ? this.host.cellBox(p.row, at) : this.host.cellBox(at, p.column); left -= b[along]; if (!(left > 0)) break; }
      return at;
    };
    this.host.show(far(Math.min(h, H - 40), "h", p.row), far(Math.min(w, W - 40), "w", p.column));
    this.host.show(p.row, p.column);
    this.position();
  }

  private key(e: KeyboardEvent): void {
    const p = this.selected, step = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[e.key];
    if (!p) return;
    if (e.key === "Escape") { this.select(null); this.host.leave(); }
    else if (this.host.locked()) return;
    else if (step && e.shiftKey) this.change(p, this.sized(p, p.width * (1 + (step[0] + step[1]) * 0.1)));
    else if (step && !e.metaKey && !e.ctrlKey && !e.altKey) this.change(p, { row: Math.max(0, p.row + step[0]), column: Math.max(0, p.column + step[1]) });
    else if (e.key === "Enter") void this.edit();
    else if (e.key === "Delete" || e.key === "Backspace") void this.remove();
    else return;
    e.preventDefault(); e.stopPropagation();
  }

  /** Another width, with the same shape. */
  private sized(p: ImagePlace, width: number): Partial<ImagePlace> {
    const w = clamp(width, Math.max(MIN, MIN * p.width / p.height), Math.min(MAX, MAX * p.width / p.height));
    return { width: Math.round(w), height: clamp(Math.round(w * p.height / p.width), MIN, MAX) };
  }

  private change(p: SheetImage, patch: Partial<ImagePlace>): void {
    Object.assign(p, patch);
    this.position();
    const { sheet } = this;
    this.host.rpc.call("sheet_image_set", { sheet, image: p.image, place: placeOf(p) }).catch((e) => { toastError(e); void this.load(sheet); });
  }

  /** The picture with one of its edges moved by (dx, dy). It keeps its shape, and the edges across
   *  from it stay where they are; the left and top ones follow cells, which it stands on. */
  private stretched(from: SheetImage, edge: string, box: DOMRect, dx: number, dy: number): Partial<ImagePlace> {
    const z = this.host.zoom(), west = edge.includes("w"), north = edge.includes("n"), shape = from.width / from.height;
    const wanted = /[ew]/.test(edge) ? from.width + (west ? -dx : dx) / z : (from.height + (north ? -dy : dy) / z) * shape;
    let size = this.sized(from, wanted);
    if (!west && !north) return size;
    const at = this.host.cellAt(west ? box.right - size.width! * z + 4 : box.left + 4, north ? box.bottom - size.height! * z + 4 : box.top + 4);
    if (!at) return {};
    const here = this.host.cellBox(from.row, from.column), there = this.host.cellBox(at.r, at.c);
    size = this.sized(from, west ? from.width + (here.x - there.x) / z : (from.height + (here.y - there.y) / z) * shape);
    return { ...size, column: west ? at.c : from.column, row: north ? at.r : from.row };
  }

  private drag(e: PointerEvent, edge: string): void {
    const p = this.selected!, from = { ...p }, box = this.nodes.get(p.image)!.box.getBoundingClientRect(), abort = new AbortController(), { signal } = abort;
    if (edge && p.in_cell) return;
    let moved = false;
    window.addEventListener("pointermove", (m) => {
      const dx = m.clientX - e.clientX, dy = m.clientY - e.clientY;
      if (!moved && Math.hypot(dx, dy) < 4) return;
      moved = this.dragging = true;
      if (edge) Object.assign(p, this.stretched(from, edge, box, dx, dy));
      else {
        const at = this.host.cellAt(box.left + dx + 8, box.top + dy + 8);
        if (at) { p.row = at.r; p.column = at.c; }
      }
      this.position();
    }, { signal });
    const end = (keep: boolean) => {
      abort.abort();
      this.dragging = false;
      if (!moved) return;
      if (keep) this.change(p, {}); else { Object.assign(p, from); this.position(); }
    };
    window.addEventListener("pointerup", () => end(true), { signal });
    window.addEventListener("pointercancel", () => end(false), { signal });
    window.addEventListener("keydown", (k) => { if (k.key === "Escape") { k.preventDefault(); k.stopPropagation(); end(false); } }, { signal, capture: true });
  }

  private async edit(): Promise<void> {
    const p = this.selected, { sheet } = this;
    if (!p || this.host.locked()) return;
    const v = await formDialog("Picture", [
      { name: "alt", label: "Description", value: p.alt, hint: "Read aloud to people who cannot see the picture." },
      { name: "where", label: "Place", type: "select", value: p.in_cell ? "in" : "over", options: [{ value: "over", label: "Over the cells" }, { value: "in", label: "In the cell" }] },
      { name: "width", label: "Width in pixels", value: String(p.width), hint: "The height follows. Not used when the picture is in a cell." },
    ], "Save", (x) => {
      const width = Number(x.width);
      if (!(width >= MIN && width <= MAX)) return wrong("width", `Write a width from ${MIN} to ${MAX}.`);
      return refusal(() => this.host.rpc.call("sheet_image_set", { sheet, image: p.image, place: { ...placeOf(p), ...(width === p.width ? {} : this.sized(p, width)), alt: x.alt, in_cell: x.where === "in" } }));
    }, { parts: [] });
    if (v) await this.load(sheet);
    this.nodes.get(p.image)?.box.focus({ preventScroll: true });
  }

  private async remove(): Promise<void> {
    const p = this.selected, { sheet } = this;
    if (!p || this.host.locked()) return;
    try { await this.host.rpc.call("sheet_image_set", { sheet, image: p.image }); } catch (e) { toastError(e); return; }
    this.select(null);
    this.host.leave();
    await this.load(sheet);
  }

  /** Ask for a file and put it on the active cell. */
  choose(sheet: number, inCell: boolean): void {
    const picker = el("input", { type: "file", accept: IMAGE_ACCEPT, hidden: true, onchange: () => { const f = picker.files?.[0]; picker.remove(); if (f) void this.add(sheet, f, inCell); } }) as HTMLInputElement;
    picker.addEventListener("cancel", () => picker.remove());
    document.body.append(picker);
    picker.click();
  }

  async add(sheet: number, file: File, inCell = false): Promise<void> {
    if (!isImage(file)) { toast("Pictures are PNG, JPEG, GIF or WebP files", "error"); return; }
    if (file.size > MAX_BYTES) { toast("A picture takes at most 5 MB", "error"); return; }
    try {
      const { r: row, c: column } = this.host.active();
      const [data, shape] = await Promise.all([
        new Promise<string>((done, fail) => { const f = new FileReader(); f.onload = () => done(String(f.result).split(",")[1] ?? ""); f.onerror = () => fail(new Error("The file could not be read")); f.readAsDataURL(file); }),
        createImageBitmap(file).then((b) => { const s = { width: b.width, height: b.height }; b.close(); return s; }, () => { throw new Error("The file is not a picture that can be shown"); }),
      ]);
      // As large as it is, but at most about four columns wide.
      const size = this.sized({ row, column, ...shape, alt: "", in_cell: false }, Math.min(shape.width, 400));
      const made = await this.host.rpc.call("sheet_image_add", { sheet, data, place: { row, column, width: size.width!, height: size.height!, alt: "", in_cell: inCell } });
      this.wanted = made.image;
      await this.load(sheet);
    } catch (e) { toastError(e); }
  }
}
