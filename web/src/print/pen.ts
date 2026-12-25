// A stand-in for the grid's canvas that keeps what is drawn as shapes and text. What the grid
// draws with a function (turned and wrapped text, sparklines, lines) comes out the same on paper,
// sharp at any size, and its text can be selected.

const SVG = "http://www.w3.org/2000/svg";
const n2 = (n: number) => String(Math.round(n * 100) / 100);

let ruler: CanvasRenderingContext2D | null = null;
let family = "";
/** The font of the grid. */
export const gridFamily = (): string => (family ||= getComputedStyle(document.documentElement).getPropertyValue("--font-grid").trim() || "sans-serif");
/** A real context, to measure text with. */
export function measuring(font: string): CanvasRenderingContext2D {
  ruler ??= document.createElement("canvas").getContext("2d")!;
  ruler.font = font;
  return ruler;
}

interface PenState { fillStyle: string; strokeStyle: string; lineWidth: number; lineJoin: string; font: string; textAlign: string; textBaseline: string; dash: number[]; turn: string }

class Pen implements PenState {
  readonly svg = document.createElementNS(SVG, "svg");
  fillStyle = "#000"; strokeStyle = "#000"; lineWidth = 1; lineJoin = "miter"; font = "13px sans-serif"; textAlign = "left"; textBaseline = "alphabetic";
  dash: number[] = [];
  turn = "";
  private stack: PenState[] = [];
  private path = "";
  private dots: [number, number, number][] = [];

  constructor(w: number, h: number) { this.svg.setAttribute("width", n2(w)); this.svg.setAttribute("height", n2(h)); }

  private add(tag: string, attrs: Record<string, string>, text?: string): void {
    const node = document.createElementNS(SVG, tag);
    for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
    if (this.turn) node.setAttribute("transform", this.turn);
    if (text !== undefined) node.textContent = text;
    this.svg.append(node);
  }
  save(): void { const { fillStyle, strokeStyle, lineWidth, lineJoin, font, textAlign, textBaseline, dash, turn } = this; this.stack.push({ fillStyle, strokeStyle, lineWidth, lineJoin, font, textAlign, textBaseline, dash, turn }); }
  restore(): void { const s = this.stack.pop(); if (s) Object.assign(this, s); }
  translate(x: number, y: number): void { this.turn += `translate(${n2(x)} ${n2(y)})`; }
  rotate(a: number): void { this.turn += `rotate(${n2(a * 180 / Math.PI)})`; }
  setLineDash(d: number[]): void { this.dash = d; }
  measureText(t: string): TextMetrics { return measuring(this.font).measureText(t); }
  fillText(t: string, x: number, y: number): void {
    const anchor = this.textAlign === "center" ? "middle" : this.textAlign === "right" ? "end" : "start";
    this.add("text", { x: n2(x), y: n2(y), fill: this.fillStyle, "text-anchor": anchor, style: `font:${this.font};white-space:pre` }, t);
  }
  fillRect(x: number, y: number, width: number, height: number): void { this.add("rect", { x: n2(x), y: n2(y), width: n2(width), height: n2(height), fill: this.fillStyle }); }
  beginPath(): void { this.path = ""; this.dots = []; }
  moveTo(x: number, y: number): void { this.path += `M${n2(x)} ${n2(y)}`; }
  lineTo(x: number, y: number): void { this.path += `L${n2(x)} ${n2(y)}`; }
  arc(x: number, y: number, r: number): void { this.dots.push([x, y, r]); }
  stroke(): void {
    if (this.path) this.add("path", { d: this.path, fill: "none", stroke: this.strokeStyle, "stroke-width": n2(this.lineWidth), "stroke-linejoin": this.lineJoin, ...(this.dash.length ? { "stroke-dasharray": this.dash.join(" ") } : {}) });
  }
  fill(): void { for (const [x, y, r] of this.dots) this.add("circle", { cx: n2(x), cy: n2(y), r: n2(r), fill: this.fillStyle }); }
}

/** What `draw` puts on a canvas of this size, as an SVG image. */
export function drawing(w: number, h: number, draw: (ctx: CanvasRenderingContext2D) => void): SVGSVGElement {
  const pen = new Pen(w, h);
  // Only the calls above are used by what is drawn here.
  draw(pen as unknown as CanvasRenderingContext2D);
  return pen.svg;
}
