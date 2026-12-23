// U.18: charts drawn from bounded, aggregated results: column, bar, line, area, scatter, pie,
// combo ("Mixed": each series as columns or as a line) and histogram, as plain SVG in the theme's colours. A chart is laid out for the size it is given, so its text
// never stretches. Every chart also carries its values as a table, for screen readers and for
// checking against the cells or the result it was drawn from.

import { el } from "./ui";

export type ChartType = "bar" | "column" | "line" | "area" | "scatter" | "pie" | "combo" | "histogram";
type Stacking = "none" | "stacked" | "percent";
export type LegendPlace = "auto" | "top" | "right" | "bottom" | "none";

/** How a chart draws its data, beyond its type. Everything left out is automatic. */
export interface ChartOptions {
  subtitle?: string;
  /** Column, bar and area charts of several series. */
  stacking?: Stacking;
  legend?: LegendPlace;
  /** Whether the value axis starts at zero; left out, `startsAtZero` says. */
  zero?: boolean;
  /** Ends of the value axis, as typed: they win over `zero`. */
  min?: number;
  max?: number;
  /** A logarithmic value axis: line and scatter charts of positive values. */
  log?: boolean;
  /** Numbers over the bars. */
  labels?: boolean;
  /** What the numbers are: "min" is written after values, "$" before them. */
  unit?: string;
  /** Series left out, by position. */
  hidden?: number[];
  /** Names given to series, by position; an empty one keeps the name in the data. */
  names?: string[];
  /** The column of the cells that holds the categories; a histogram counts it instead. */
  category?: number;
  /** Combo: series drawn as lines, by position; left out, all but the first one shown. */
  lines?: number[];
  /** Series on the axis at the right, by position. Left out, a combo chart puts its lines there
   *  when they are of another size than its columns. */
  right?: number[];
  /** The right axis's own ends and unit. */
  right_min?: number;
  right_max?: number;
  right_unit?: string;
  /** Histogram: how many buckets, or how wide each is (it wins); left out, round ones are chosen. */
  bins?: number;
  bin_size?: number;
}

/** How the source writes its numbers, for ticks and labels. */
interface NumberStyle { percent?: boolean; prefix?: string }

interface Series {
  name: string;
  values: (number | null)[];
  /** A place in the palette of its own; left out, its place among the series drawn. */
  color?: number;
  /** How its own numbers are written, when not as the chart's. */
  format?: NumberStyle;
  /** Drawn as a line in a combo chart, and on the axis at the right (`placesOf`). */
  line?: boolean;
  right?: boolean;
}

export interface ChartData {
  /** One label per category (x axis, bar or slice). */
  labels: string[];
  series: Series[];
  title?: string;
  /** The categories as numbers, for a scatter chart's horizontal axis, and what they are. */
  x?: (number | null)[];
  xName?: string;
  format?: NumberStyle;
  /** Histogram: where its buckets start and end, one more than there are labels. */
  edges?: number[];
}

interface Frame {
  width: number;
  height: number;
  /** Space around the drawing. */
  pad: number;
  /** Draw the title and the subtitle. */
  heading: boolean;
  options?: ChartOptions;
}

const NS = "http://www.w3.org/2000/svg";
const MAX_CATEGORIES = 100;
const MAX_POINTS = 1000;
/** Series colours (tokens.css): as many as a chart may have series. */
const COLORS = 20;
/** Slices a pie shows at most. */
const SLICES = 8;
const TICK = 11, TEXT = 12, TITLE = 14;

type Attrs = Record<string, string | number>;

function svgEl<K extends keyof SVGElementTagNameMap>(tag: K, attrs: Attrs, text?: string): SVGElementTagNameMap[K] {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, typeof v === "number" ? String(Math.round(v * 100) / 100) : v);
  if (text !== undefined) e.textContent = text;
  return e;
}

// ------------------------------------------------------------------ text

let pen: CanvasRenderingContext2D | null = null;
let family = "";
function widthOf(text: string, size = TICK, weight = 400): number {
  pen ??= document.createElement("canvas").getContext("2d");
  family ||= getComputedStyle(document.documentElement).getPropertyValue("--font-ui").trim() || "sans-serif";
  if (!pen) return text.length * size * 0.58;
  pen.font = `${weight} ${size}px ${family}`;
  return pen.measureText(text).width;
}

/** `text`, shortened with an ellipsis to at most `max` pixels. */
function fit(text: string, max: number, size = TICK, weight = 400): string {
  if (widthOf(text, size, weight) <= max) return text;
  let lo = 0, hi = text.length;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (widthOf(`${text.slice(0, mid).trimEnd()}…`, size, weight) <= max) lo = mid; else hi = mid - 1;
  }
  return lo ? `${text.slice(0, lo).trimEnd()}…` : "";
}

// ------------------------------------------------------------------ numbers

const finite = (v: number | null | undefined): v is number => typeof v === "number" && Number.isFinite(v);

const digits = (v: number, min: number, max: number) => v.toLocaleString(undefined, { minimumFractionDigits: min, maximumFractionDigits: max });

/** Decimals that write multiples of `step` exactly. */
function decimalsOf(step: number): number {
  for (let d = 0; d < 8; d++) if (Math.abs(step * 10 ** d - Math.round(step * 10 ** d)) < 1e-6 * 10 ** d * Math.max(1, step)) return d;
  return 8;
}

const SCALES: [number, string][] = [[1e12, "T"], [1e9, "B"], [1e6, "M"], [1e3, "k"]];

function signed(v: number, text: string, f: NumberStyle): string {
  return `${v < 0 ? "−" : ""}${f.prefix ?? ""}${text}`;
}

/** Tick texts in one style per axis: 0, 200k, 1M; 0%, 25%; 0, 0.5, 1. */
function tickTexts(ticks: number[], f: NumberStyle): string[] {
  const top = Math.max(...ticks.map(Math.abs));
  const steps = ticks.slice(1).map((t, i) => Math.abs(t - ticks[i]));
  const step = steps.length ? Math.min(...steps) : top || 1;
  return ticks.map((t) => {
    const a = Math.abs(t);
    if (f.percent) return signed(t, `${digits(a * 100, 0, Math.min(4, decimalsOf(step * 100)))}%`, f);
    if (top >= 1e4) {
      const scale = SCALES.find(([s]) => a >= s);
      if (scale) return signed(t, `${digits(a / scale[0], 0, 2)}${scale[1]}`, f);
      return signed(t, digits(a, 0, 0), f);
    }
    if (top < 1e-4 && a) return signed(t, a.toExponential(1), f);
    const d = Math.min(6, decimalsOf(step));
    return signed(t, digits(a, t ? d : 0, d), f);
  });
}

/** Writes the numbers over bars: short, and with the same decimals on all of them. */
function labelWriter(values: number[], f: NumberStyle): (v: number) => string {
  const top = Math.max(0, ...values.map(Math.abs));
  if (f.percent) { const d = values.every((v) => Number.isInteger(Math.round(v * 1e6) / 1e4)) ? 0 : 1; return (v) => signed(v, `${digits(Math.abs(v) * 100, d, d)}%`, f); }
  if (top >= 1e4) {
    // One unit for all of them (0.5M beside 2.0M, not 500k), unless the smallest would vanish in it.
    const one = SCALES.find(([s]) => top >= s)!;
    const common = values.every((v) => !v || Math.abs(v) >= one[0] / 10);
    const short = (more: number) => (v: number) => {
      const a = Math.abs(v), scale = common ? one : SCALES.find(([s]) => a >= s);
      if (!scale || !v) return signed(v, digits(a, 0, 0), f);
      const n = a / scale[0], d = more + ((common ? top / one[0] : n) >= 100 ? 0 : 1);
      return signed(v, `${digits(n, d, d)}${scale[1]}`, f);
    };
    // Enough digits that different values read differently: 111.3k and 110.9k, not 111k twice.
    const different = new Set(values).size;
    const more = [0, 1, 2].find((m) => new Set(values.map(short(m))).size === different) ?? 2;
    return short(more);
  }
  // Large values that lie far enough apart need no decimals to differ.
  const d = values.every(Number.isInteger) || (top >= 100 && top - Math.min(...values) >= 10) ? 0 : top >= 10 ? 1 : 2;
  return (v) => signed(v, digits(Math.abs(v), d, d), f);
}

/** The number in full, for the tooltip. */
function fullText(v: number, f: NumberStyle, unit?: string): string {
  const a = Math.abs(v);
  const text = f.percent ? `${digits(a * 100, 0, 2)}%` : a && a < 0.01 ? String(Number(a.toPrecision(3))) : digits(a, 0, a < 1 ? 4 : 2);
  return signed(v, text, f) + (unit ? ` ${unit}` : "");
}

/** Round values from at or below `lo` to at or above `hi`, in at most `count` steps. */
function niceTicks(lo: number, hi: number, count: number): number[] {
  if (!(hi > lo)) hi = lo + (Math.abs(lo) || 1);
  const raw = (hi - lo) / Math.max(1, count);
  const mag = 10 ** Math.floor(Math.log10(raw));
  for (const m of [1, 2, 2.5, 5, 10, 20]) {
    const step = m * mag;
    if (step < raw * (1 - 1e-9)) continue;
    const from = Math.floor(lo / step + 1e-9), to = Math.ceil(hi / step - 1e-9);
    if (to - from > count && m < 20) continue;
    return Array.from({ length: to - from + 1 }, (_, i) => Number(((from + i) * step).toPrecision(12)));
  }
  return [lo, hi];
}

/** Ticks of a logarithmic axis: powers of ten, with 2 and 5 between when there are few. */
function logTicks(lo: number, hi: number, count: number): number[] {
  const from = Math.floor(Math.log10(lo) + 1e-9), to = Math.max(from + 1, Math.ceil(Math.log10(hi) - 1e-9));
  const every = Math.max(1, Math.ceil((to - from) / Math.max(1, count)));
  const out: number[] = [];
  for (let p = from; p <= to; p += every) for (const m of to - from <= 1 ? [1, 2, 5] : [1]) if (m === 1 || p < to) out.push(m * 10 ** p);
  if (out[out.length - 1] < 10 ** to) out.push(10 ** (from + every * Math.ceil((to - from) / every)));
  return out;
}

// ------------------------------------------------------------------ drawing

/** A bar square at its base and rounded (3 px) at its end. `dir`: where the end points. */
function barPath(x: number, y: number, w: number, h: number, dir: "up" | "down" | "left" | "right" | null): string {
  const n = (v: number) => Math.round(v * 100) / 100;
  const r = dir ? Math.min(3, w / 2, h / 2) : 0;
  const [tl, tr, br, bl] = [dir === "up" || dir === "left", dir === "up" || dir === "right", dir === "down" || dir === "right", dir === "down" || dir === "left"].map((on) => (on ? r : 0));
  const arc = (q: number, dx: number, dy: number) => (q ? `a${n(q)} ${n(q)} 0 0 1 ${n(dx)} ${n(dy)}` : "");
  return `M${n(x + tl)} ${n(y)}H${n(x + w - tr)}${arc(tr, tr, tr)}V${n(y + h - br)}${arc(br, -br, br)}H${n(x + bl)}${arc(bl, -bl, -bl)}V${n(y + tl)}${arc(tl, tl, -tl)}Z`;
}

/** Whether a chart's value axis starts at zero. The size of a bar, a column or an area is what
 *  is read, so theirs does until a person says otherwise; lines and points are fitted. */
export const startsAtZero = (type: string, o: ChartOptions = {}): boolean => o.zero ?? (type !== "line" && type !== "scatter");

/** The class that colours series `i`; every one has a colour of its own, in a fixed order. */
export const seriesColor = (i: number): string => `chart-c${i % COLORS}`;
/** Lines differ in their dashes too, not in colour alone. */
const dashOf = (i: number): string => (i ? ` chart-dash-${(i - 1) % 4}` : "");
const colorOf = (s: Series, i: number) => seriesColor(s.color ?? i);

/** Whether series of this chart may stand on an axis at the right. */
export const takesRightAxis = (type: string, o: ChartOptions = {}): boolean =>
  type === "combo" || type === "line" || ((type === "column" || type === "area") && (o.stacking ?? "none") === "none");

const sizeOf = (s: Pick<Series, "values">): number => s.values.reduce<number>((n, v) => (finite(v) ? Math.max(n, Math.abs(v)) : n), 0);
/** Under this part of the largest series, one drawn beside it lies flat on zero. */
const TINY = 0.02;

/** Where each series is drawn: as a line or not, and on which axis. By position in the data; a
 *  hidden one has the place it would have. Some series always keeps the left axis. */
export function placesOf(type: string, o: ChartOptions, series: Pick<Series, "values">[]): { line: boolean; right: boolean }[] {
  const shown = series.map((_, i) => i).filter((i) => !o.hidden?.includes(i));
  const line = series.map((_, i) => type === "line" || (type === "combo" && (o.lines ? o.lines.includes(i) : i !== (shown[0] ?? 0))));
  const none = series.map((_, i) => ({ line: line[i], right: false }));
  if (!takesRightAxis(type, o) || shown.length < 2) return none;
  let right = series.map((_, i) => !!o.right?.includes(i));
  if (type === "combo" && !o.right) {
    // Lines of another size than the columns get an axis of their own.
    const size = (lines: boolean) => Math.max(0, ...shown.filter((i) => line[i] === lines).flatMap((i) => series[i].values).filter(finite).map(Math.abs));
    const a = size(true), b = size(false), mixed = shown.some((i) => line[i]) && shown.some((i) => !line[i]);
    right = line.map((l) => l && mixed && (a * 4 < b || b * 4 < a));
  }
  if (!o.right && !shown.some((i) => right[i])) {
    // A series far smaller than the others would lie on zero: it gets the axis at the right.
    const largest = Math.max(...shown.map((i) => sizeOf(series[i])));
    right = series.map((s, i) => shown.includes(i) && sizeOf(s) > 0 && sizeOf(s) < largest * TINY);
  }
  return shown.every((i) => right[i]) ? none : series.map((_, i) => ({ line: line[i], right: right[i] }));
}

/** What a person should know about the sizes of the series: one that moved to the right axis by
 *  itself, and one that no axis shows. */
function sizeNote(type: string, o: ChartOptions, series: Series[]): string {
  if (type === "pie" || type === "histogram" || series.length < 2 || o.stacking === "percent" || o.log) return "";
  const names = (all: Series[]) => all.map((s) => s.name).join(", ").replace(/, ([^,]*)$/, " and $1");
  const flat = series.filter((s) => { const beside = series.filter((x) => !!x.right === !!s.right); return sizeOf(s) > 0 && sizeOf(s) < Math.max(...beside.map(sizeOf)) * TINY; });
  if (flat.length) return `${names(flat)} ${flat.length > 1 ? "are" : "is"} too small to see on this scale`;
  const moved = o.right ? [] : series.filter((s) => s.right), rest = series.filter((s) => !s.right);
  const much = moved.length && Math.max(...moved.map(sizeOf)) < Math.max(...rest.map(sizeOf)) * TINY;
  return much ? `${names(moved)} ${moved.length > 1 ? "are" : "is"} much smaller, so the right axis shows ${moved.length > 1 ? "them" : "it"}` : "";
}

/** Bars, areas and points of several series differ in more than their colour: every one after the
 *  first carries lines or dots in the colour of the card. */
function texture(p: Plan, k: number): string | null {
  const kind = k % 4;
  if (!kind || p.series.length < 2) return null;
  const id = `${p.key}-t${kind}`;
  if (!p.svg.querySelector(`#${id}`)) {
    const size = kind === 2 ? 5 : 6, pattern = svgEl("pattern", { id, width: size, height: size, patternUnits: "userSpaceOnUse", class: "chart-texture" });
    pattern.append(kind === 1 ? svgEl("path", { d: "M-1 1L1 -1M-1 7L7 -1M5 7L7 5" }) : kind === 2 ? svgEl("circle", { cx: 2.5, cy: 2.5, r: 0.9 }) : svgEl("path", { d: "M0 3H6" }));
    p.svg.prepend(pattern);
  }
  return `url(#${id})`;
}
/** `shape` with the texture of series `k` over it. */
function filled(p: Plan, k: number, shape: SVGElement): SVGElement[] {
  const over = texture(p, k);
  if (!over) return [shape];
  const again = shape.cloneNode() as SVGElement;
  again.setAttribute("class", "chart-over");
  again.setAttribute("fill", over);
  return [shape, again];
}
/** A point of series `k`: a circle, a square, a triangle or a diamond. */
function pointMark(k: number, x: number, y: number, r: number, attrs: Attrs): SVGElement {
  const n = (v: number) => Math.round(v * 100) / 100, s = r * 0.9, t = r * 1.2;
  return k % 4 === 0 ? svgEl("circle", { cx: x, cy: y, r, ...attrs })
    : k % 4 === 1 ? svgEl("rect", { x: x - s, y: y - s, width: 2 * s, height: 2 * s, ...attrs })
    : svgEl("path", { d: k % 4 === 2 ? `M${n(x)} ${n(y - t)}L${n(x + t)} ${n(y + s)}H${n(x - t)}Z` : `M${n(x)} ${n(y - t)}L${n(x + t)} ${n(y)}L${n(x)} ${n(y + t)}L${n(x - t)} ${n(y)}Z`, ...attrs });
}

/** Where the tooltip belongs: above `y`, or beside [x0, x1] when there is no room above. */
interface Spot { index: number; series?: number; x: number; y: number; x0: number; x1: number }

const observers = new WeakMap<HTMLElement, ResizeObserver>();

/** Draw `data` as a `type` chart into `out` (replacing its content), as wide as `out` is, and
 *  again when that changes. */
export function renderChart(out: HTMLElement, data: ChartData, type: ChartType): void {
  observers.get(out)?.disconnect();
  const n = Math.min(data.labels.length, MAX_CATEGORIES);
  const height = type === "bar" ? Math.max(180, 24 * n + 60) : 288;
  let shown = 0;
  const paint = (width: number) => { shown = width; paintChart(out, data, type, { width, height, pad: 4, heading: false }); };
  out.tabIndex = 0;
  out.setAttribute("role", "group");
  out.setAttribute("aria-label", `${data.title || "Chart"}. Arrow keys read its values.`);
  out.onkeydown = (e) => {
    const by = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1, Escape: 0 }[e.key];
    if (by === undefined || e.target !== out) return;
    if (by) e.preventDefault();
    stepChart(out, by);
  };
  out.onblur = () => stepChart(out, 0);
  paint(Math.max(240, Math.round(out.clientWidth) || 640));
  const watch = new ResizeObserver((entries) => {
    const w = Math.round(entries[entries.length - 1].contentRect.width);
    if (w >= 120 && w !== shown) paint(w);
  });
  watch.observe(out);
  observers.set(out, watch);
}

/** Draw a chart at a given size. Returns false when there was nothing to plot. */
export function paintChart(out: HTMLElement, data: ChartData, type: ChartType, frame: Frame): boolean {
  const o = frame.options ?? {};
  // Colours go by place in the chart: the first series drawn has the first one, whichever
  // column it comes from.
  const places = placesOf(type, o, data.series);
  const all = data.series.map((s, i): Series => ({ ...s, ...places[i] })).filter((_, i) => !o.hidden?.includes(i)).map((s, i): Series => ({ ...s, color: s.color ?? i }));
  // A long list of points still reads as a line; that many bars do not.
  const cap = frame.heading && (type === "line" || type === "area" || type === "scatter") ? MAX_POINTS : MAX_CATEGORIES;
  const labels = data.labels.slice(0, cap);
  const series = all.map((s) => ({ ...s, values: s.values.slice(0, cap) }));
  if (!labels.length || !series.some((s) => s.values.some(finite))) {
    out.replaceChildren(el("p", { class: "chart-empty" }, "Nothing to chart."));
    return false;
  }
  const { width: W, height: H, pad } = frame;
  const svg = svgEl("svg", { viewBox: `0 0 ${W} ${H}`, width: W, height: H, class: `chart chart-${type}`, role: "img",
    "aria-label": `${data.title || "Chart"}: ${type === "combo" ? "mixed" : type} chart of ${series.map((s) => s.name).join(", ")} ${type === "histogram" ? "by size" : "by category"}` });
  const card = el("div", { class: "chart-card" });
  card.append(svg);
  const cut = data.labels.length > cap ? `First ${digits(cap, 0, 0)} of ${digits(data.labels.length, 0, 0)} categories` : "";
  // A money sign goes before each number, another unit is named under the title.
  const sign = (u?: string) => (/^[$€£¥₹]$/.test(u ?? "") ? u : undefined);
  const symbol = sign(o.unit), symbol2 = sign(o.right_unit), two = series.some((s) => s.right);
  const words = [o.unit && !symbol ? `in ${o.unit}` : "", two && o.right_unit && !symbol2 ? `in ${o.right_unit}` : ""];
  const unit = two && words[1] ? [words[0] && `Left ${words[0]}`, `${words[0] ? "right" : "Right"} ${words[1]}`].filter(Boolean).join(", ") : words[0];
  const styled = (right: boolean, prefix?: string): NumberStyle => ({ ...(two ? styleOf(series.filter((s) => !!s.right === right), data.format) : data.format), ...(prefix ? { prefix } : {}) });
  const facing = type === "scatter" && data.xName ? `${series.length === 1 ? series[0].name : "Values"} against ${data.xName}` : "";
  const plan: Plan = { key: `chart-${++clips}`, note: sizeNote(type, o, series), svg, card, labels, series, type, o: { ...o, unit: symbol || type === "histogram" ? undefined : o.unit, right_unit: symbol2 ? undefined : o.right_unit }, f: type === "histogram" ? {} : styled(false, symbol), f2: type === "histogram" ? styled(false, symbol) : styled(true, symbol2), W, H, pad, left: pad, right: W - pad, top: pad, bottom: H - pad, x: data.x?.slice(0, cap), edges: data.edges };
  layoutHead(plan, frame.heading ? data.title ?? "" : "", [o.subtitle ?? (frame.heading && facing.toLowerCase() !== data.title?.toLowerCase() ? facing : ""), unit, cut].filter(Boolean).join(" · "));
  if (type === "pie") drawPie(plan);
  else if (type === "bar") drawBars(plan);
  else drawColumns(plan);
  card.append(valueTable(labels, series));
  out.replaceChildren(card);
  return true;
}

/** The way all of these series write their numbers, else the chart's own. */
function styleOf(series: Series[], own: NumberStyle = {}): NumberStyle {
  const all = series.map((s) => s.format ?? own), f = all[0] ?? own;
  return { percent: all.every((x) => x.percent), prefix: all.every((x) => x.prefix === f.prefix) ? f.prefix : undefined };
}

interface Plan {
  /** Names of its own for the parts of the drawing that others point to. */
  key: string;
  /** Said under the legend. */
  note: string;
  svg: SVGSVGElement;
  card: HTMLElement;
  labels: string[];
  series: Series[];
  type: ChartType;
  o: ChartOptions;
  /** How numbers are written on the left axis, and on the right one. */
  f: NumberStyle;
  f2: NumberStyle;
  W: number; H: number; pad: number;
  /** What is left for the plot; the parts around it take their share. */
  left: number; right: number; top: number; bottom: number;
  x?: (number | null)[];
  edges?: number[];
  /** The names go at the ends of the lines instead of in a legend. */
  endNames?: boolean;
}

interface Key { name: string; cls: string; w: number; line?: boolean; axis?: string; at?: number }

/** The title, the subtitle and the legend; the plot gets the rest. */
function layoutHead(p: Plan, title: string, subtitle: string): void {
  const { svg, pad } = p;
  const inner = p.W - 2 * pad;
  const line = p.type === "line", combo = p.type === "combo";
  const place = p.o.legend ?? "auto";
  const wants = p.type === "pie" ? place !== "none" && p.W < 300 : place !== "none" && p.series.length > 1;
  const two = p.series.some((s) => s.right), dashes = linePlaces(p);
  const names: Key[] = p.type === "pie" ? slicesOf(p, SLICES).map((s) => ({ name: s.name, cls: s.cls, w: 0 }))
    : p.series.slice(0, COLORS).map((s, i) => ({ name: s.name, cls: `${colorOf(s, i)}${s.line ? dashOf(dashes[i]) : ""}`, w: 0, line: s.line, axis: s.right ? " (right axis)" : "", at: i }));
  if (p.type !== "pie" && p.series.length > COLORS) names.push({ name: `${p.series.length - COLORS} more`, cls: "chart-rest", w: 0 });
  const lineMark = line || (combo && dashes.filter((d) => d >= 0).length > 1) ? 20 : combo ? 12 : 8;
  const max = place === "right" ? Math.min(160, inner * 0.35) : inner;
  const markOf = (k: Key) => (k.line ? lineMark : 10);
  for (const k of names) { const axis = k.axis ?? "", mark = markOf(k); k.name = fit(k.name, max - mark - 6 - (axis ? widthOf(axis, TEXT) : 0), TEXT) + axis; k.w = mark + 6 + widthOf(k.name, TEXT); }
  const total = names.reduce((n, k) => n + k.w, 0) + 16 * (names.length - 1);
  const key = (k: Key, x: number, y: number) => {
    svg.append(k.line ? svgEl("line", { x1: x + 1, x2: x + markOf(k) - 1, y1: y - 4, y2: y - 4, class: `chart-line ${k.cls}` })
      : p.type === "scatter" ? pointMark(k.at ?? 0, x + 4, y - 4, 4, { class: `chart-fill ${k.cls}` })
      : svgEl("rect", { x, y: y - 9, width: 10, height: 10, rx: 2, class: `chart-fill ${k.cls}` }),
      svgEl("text", { x: x + markOf(k) + 6, y, class: "chart-key" }, k.name));
  };
  const textured = p.type === "column" || p.type === "bar" || p.type === "combo" || p.type === "area";
  const swatches = (k: Key, x: number, y: number) => { const over = textured && !k.line && k.at !== undefined ? texture(p, k.at) : null; if (over) svg.append(svgEl("rect", { x, y: y - 9, width: 10, height: 10, rx: 2, fill: over })); };
  const rows: Key[][] = [[]];
  let used = 0;
  for (const k of names) {
    if (rows[rows.length - 1].length && used + 16 + k.w > inner) { rows.push([]); used = 0; }
    used += (used ? 16 : 0) + k.w;
    rows[rows.length - 1].push(k);
  }
  // Several rows line up in columns of one width.
  const column = Math.max(0, ...names.map((k) => k.w)) + 16;
  if (rows.length > 1) {
    const each = Math.max(1, Math.floor((inner + 16) / column));
    rows.length = 0;
    for (let i = 0; i < names.length; i += each) rows.push(names.slice(i, i + each));
  }
  const drawRows = (y: number) => rows.forEach((row, i) => { let x = pad; for (const k of row) { key(k, x, y + 12 + i * 20); swatches(k, x, y + 12 + i * 20); x += rows.length > 1 ? column : k.w + 16; } });

  let legend = wants;
  // Up to four lines that end well apart are named at their ends, so they need no legend.
  if (legend && place === "auto" && line && !two && p.series.length <= 4 && endsApart(p)) { p.endNames = true; legend = false; }

  // A small chart keeps its plot rather than a tall legend; the tooltip names the series.
  if (legend && place === "auto" && !two && p.H - 2 * pad - 60 - rows.length * 20 < 60) legend = false;

  let y = pad;
  const beside = legend && (place === "auto" || place === "top") && !!title && widthOf(title, TITLE, 600) + 24 + total <= inner;
  if (title) {
    svg.append(svgEl("text", { x: pad, y: y + 15, class: "chart-title" }, fit(title, inner - (beside ? total + 24 : 0), TITLE, 600)));
    if (beside) { let x = p.W - pad - total; for (const k of names) { key(k, x, y + 14); swatches(k, x, y + 14); x += k.w + 16; } }
    y += 20;
  }
  if (subtitle) { svg.append(svgEl("text", { x: pad, y: y + 13, class: "chart-subtitle" }, fit(subtitle, inner, TEXT))); y += 17; }
  if (legend && !beside && (place === "auto" || place === "top")) { y += title || subtitle ? 6 : 0; drawRows(y); y += rows.length * 20 - 4; }
  if (legend && place === "bottom") { p.bottom -= rows.length * 20 + 4; drawRows(p.bottom + 8); }
  if (legend && place === "right") {
    const w = Math.max(...names.map((k) => k.w));
    p.right -= w + 16;
    names.forEach((k, i) => { key(k, p.right + 16, y + 22 + i * 20); swatches(k, p.right + 16, y + 22 + i * 20); });
  }
  if (p.note) { svg.append(svgEl("text", { x: pad, y: y + 13, class: "chart-remark" }, fit(p.note, inner, TICK))); y += 17; }
  p.top = y + (y > pad ? 14 : 8);
}

/** Each series's place among those drawn as lines, -1 for the others: lines differ in their dashes. */
function linePlaces(p: Plan): number[] {
  let n = 0;
  return p.series.map((s) => (s.line ? n++ : -1));
}

/** Whether the lines' last points leave room for a name each. */
function endsApart(p: Plan): boolean {
  if (Math.max(...p.series.map((s) => widthOf(s.name, TICK, 500))) > Math.min(110, p.W * 0.22)) return false;
  const n = p.labels.length;
  const ends = p.series.map((s) => s.values[n - 1]);
  if (!ends.every(finite)) return false;
  const all = p.series.flatMap((s) => s.values).filter(finite);
  const span = Math.max(...all) - lowest(p, all) || 1, height = (p.H - 2 * p.pad - 80) * 0.85;
  const at = (ends as number[]).sort((a, b) => a - b);
  return at.every((v, i) => !i || ((v - at[i - 1]) / span) * height >= 11);
}

/** Where a value axis starts when nobody typed it: at zero, except for a line whose values are
 *  all far from it, and where a person turned that off. */
function lowest(p: Plan, values: number[]): number {
  const lo = Math.min(...values), hi = Math.max(...values);
  if (startsAtZero(p.type, p.o)) return Math.min(0, lo);
  if (p.type === "line") return p.o.zero === undefined && lo <= 0.4 * hi ? Math.min(0, lo) : lo;
  // Fitted columns: the smallest one still shows.
  return lo > 0 ? Math.max(0, lo - ((hi - lo) * 0.1 || lo * 0.1)) : lo;
}

interface Axis { ticks: number[]; texts: string[]; log: boolean; at(v: number): number; zero: number; hi: number }

/** A plain axis over evenly spaced ticks. */
function evenAxis(ticks: number[], f: NumberStyle): Axis {
  const from = ticks[0], to = ticks[ticks.length - 1], at = (v: number) => (v - from) / (to - from || 1);
  return { ticks, texts: tickTexts(ticks, f), log: false, at, zero: Math.max(0, Math.min(1, at(0))), hi: to };
}

const ROUND = [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10];
/** The round numbers from about `least` up. */
function* rounds(least: number, steps = ROUND): Generator<number> {
  const mag = 10 ** Math.floor(Math.log10(least));
  for (const by of [1, 10, 100]) for (const m of steps) if (m * mag * by >= least * (1 - 1e-9)) yield m * mag * by;
}
const stepsFrom = (first: number, count: number, step: number) => Array.from({ length: count + 1 }, (_, i) => Number(((first + i) * step).toPrecision(12)));

/** Two axes that share their guides: as many steps on the right as on the left, and one zero
 *  line when both have a zero. `lo` and `hi` are the ends of the right axis's values. */
function pairAxes(p: Plan, left: Axis, lo: number, hi: number): [Axis, Axis] {
  let ticks = left.ticks;
  const zero = ticks.findIndex((t) => Math.abs(t) < 1e-12);
  if (lo <= 0 && hi >= 0 && zero >= 0) {
    let down = zero, up = ticks.length - 1 - zero;
    const step = ticks[1] - ticks[0];
    if (lo < 0 && !down) down = Math.max(1, Math.min(up, Math.ceil((-lo / Math.max(hi, -lo / up)) * up)));
    if (hi > 0 && !up) up = Math.max(1, Math.min(down, Math.ceil((hi / Math.max(-lo, hi / down)) * down)));
    if (down + up !== ticks.length - 1) ticks = stepsFrom(-down, down + up, step);
    const least = Math.max(up ? hi / up : 0, down ? -lo / down : 0) || 1;
    return [ticks === left.ticks ? left : evenAxis(ticks, p.f), evenAxis(stepsFrom(-down, down + up, rounds(least).next().value!), p.f2)];
  }
  const count = ticks.length - 1;
  if (!(hi > lo)) hi = lo + (Math.abs(lo) || 1);
  for (const step of rounds((hi - lo) / count)) {
    const first = Math.floor(lo / step + 1e-9);
    if ((first + count) * step >= hi - 1e-9 * step) return [left, evenAxis(stepsFrom(first, count, step), p.f2)];
  }
  return [left, evenAxis(niceTicks(lo, hi, count), p.f2)];
}

/** The value axis: `at` gives a value's place between 0 (the axis's start) and 1. */
function valueAxis(p: Plan, values: number[], length: number): Axis {
  const { o } = p;
  const log = !!o.log && (p.type === "line" || p.type === "scatter") && values.every((v) => v > 0);
  const percent = stackingOf(p) === "percent";
  let lo = p.type === "scatter" && !o.zero ? spread(values)[0] : lowest(p, values), hi = Math.max(...values);
  if (p.type !== "line" && p.type !== "scatter") hi = Math.max(0, hi);
  if (log) lo = Math.min(...values);
  if (finite(o.min) && (!log || o.min > 0)) lo = o.min;
  if (finite(o.max) && (!log || o.max > 0)) hi = o.max;
  if (!(hi > lo)) hi = lo + (Math.abs(lo) || 1);
  // A histogram counts: its axis has no halves.
  const count = Math.max(p.type === "histogram" && hi < 2 ? 1 : 2, Math.min(5, Math.floor(length / 26), p.type === "histogram" ? Math.max(1, Math.ceil(hi)) : 5));
  let ticks = log ? logTicks(lo, hi, count) : percent ? niceTicks(Math.max(-1, lo), Math.min(1, hi), count) : niceTicks(lo, hi, count);
  // Ends the person set are kept exactly.
  let from = ticks[0], to = ticks[ticks.length - 1];
  // A value a hair over a step needs no whole step more: 2,000,266 stands on an axis up to 2M.
  const under = ticks[ticks.length - 2], over = hi - under;
  if (!log && !percent && ticks.length > 2 && !finite(o.max) && over > 0 && over < (to - under) * 0.03) { ticks = ticks.slice(0, -1); to = hi; }
  if (finite(o.min) && lo === o.min) from = lo;
  if (finite(o.max) && hi === o.max) to = hi;
  ticks = ticks.filter((t) => t >= from - 1e-12 && t <= to + 1e-12);
  const scale = (v: number) => (log ? Math.log10(v) : v);
  const at = (v: number) => (scale(Math.max(v, log ? from : -Infinity)) - scale(from)) / (scale(to) - scale(from) || 1);
  return { ticks, texts: tickTexts(ticks, percent ? { percent: true } : p.f), log, at, zero: Math.max(0, Math.min(1, log ? 0 : at(0))), hi: to };
}

/** The ends of a numeric axis of points, with a little air. */
function spread(values: number[]): [number, number] {
  const lo = Math.min(...values), hi = Math.max(...values), air = (hi - lo) * 0.04;
  return [lo >= 0 && lo < 0.3 * hi ? 0 : lo - air, hi + air];
}

const stackingOf = (p: Plan): Stacking =>
  p.series.length > 1 && (p.type === "column" || p.type === "bar" || p.type === "area") ? p.o.stacking ?? "none" : "none";

/** Where each value starts and ends when stacked: [from, to] by series and category. */
function stackOf(p: Plan): ([number, number] | null)[][] {
  const mode = stackingOf(p);
  const up = p.labels.map(() => 0), down = p.labels.map(() => 0);
  const whole = p.labels.map((_, i) => p.series.reduce((n, s) => n + Math.abs(finite(s.values[i]) ? s.values[i]! : 0), 0) || 1);
  return p.series.map((s) => p.labels.map((_, i): [number, number] | null => {
    const v = s.values[i];
    if (!finite(v)) return null;
    const part = mode === "percent" ? v / whole[i] : v;
    const sums = part < 0 ? down : up;
    const from = sums[i];
    sums[i] += part;
    return [from, sums[i]];
  }));
}

/** The values a stacked chart's axis covers: where its parts start and end, or, for an axis that
 *  need not reach zero, only where they end. */
const heights = (p: Plan, stack: ([number, number] | null)[][]): number[] =>
  stack.flat().flatMap((s) => (!s ? [] : startsAtZero(p.type, p.o) || stackingOf(p) === "percent" ? s : [s[1]]));

/** Column, line, area and scatter charts: categories along the bottom, values up the side. */
function drawColumns(p: Plan): void {
  const { svg, labels, series, type } = p;
  const n = labels.length;
  const stacked = stackingOf(p) !== "none" ? stackOf(p) : null;
  // Its own place is kept with each series: colours and stacks go by it.
  const bars = type === "combo" || type === "column" || type === "histogram" ? series.map((s, k) => ({ s, k })).filter(({ s }) => type !== "combo" || !s.line) : [];
  const over = type === "combo" ? series.map((s, k) => ({ s, k })).filter(({ s }) => s.line) : [];
  const numbers = (all: Series[]) => all.flatMap((s) => s.values).filter(finite);
  const two = series.some((s) => s.right), second = numbers(series.filter((s) => s.right));
  const plotted = (stacked ? heights(p, stacked) : numbers(series.filter((s) => !s.right))).filter(finite);
  const writers = [labelWriter(plotted, p.f), labelWriter(second, p.f2)], write = (s: Series, v: number) => writers[s.right ? 1 : 0](v);
  // Numbers over all the bars, or over none: they need room side by side.
  const room = ((p.right - p.left - (two ? 88 : 44)) / n) * (bars.length > 1 ? 0.68 / bars.length : 1) - 4;
  const barLabels = (type === "column" || type === "histogram") && !stacked && (p.o.labels ?? n * series.length <= 12) && Math.max(...bars.flatMap(({ s }) => s.values.filter(finite).map((v) => widthOf(write(s, v), TICK, 500)))) <= room;
  if (barLabels) p.top += 10;
  const bottom = p.bottom - 20, tall = bottom - p.top;
  let axis = valueAxis(p, plotted.length ? plotted : [0, 1], tall), axis2: Axis | null = null;
  if (two) {
    // The right axis has its own ends, and what else is said of the axis holds for both.
    const q: Plan = { ...p, f: p.f2, o: { ...p.o, min: p.o.right_min, max: p.o.right_max } }, values = second.length ? second : [0, 1];
    axis2 = valueAxis(q, values, tall);
    if (!axis.log && !axis2.log && ![p.o.min, p.o.max, p.o.right_min, p.o.right_max].some(finite)) {
      const hi = Math.max(...values);
      [axis, axis2] = pairAxes(p, axis, lowest(q, values), type === "line" ? hi : Math.max(0, hi));
    }
  }
  // An axis that starts above zero is marked at its foot, and the mark needs a little room.
  const isBroken = (a: Axis | null) => !!a && type !== "scatter" && !a.log && a.at(0) < 0;
  const broken = isBroken(axis), notch = broken ? 6 : 0, broken2 = isBroken(axis2), notch2 = broken2 ? 6 : 0;
  const left = p.left + Math.max(...axis.texts.map((t) => widthOf(t))) + 8 + notch;
  const endWidth = p.endNames ? Math.max(...series.map((s) => widthOf(s.name, TICK, 500))) + 8 : 0;
  const right = p.right - endWidth - (axis2 ? Math.max(...axis2.texts.map((t) => widthOf(t))) + 8 + notch2 : 0);
  const axisOf = (s: Series) => (s.right && axis2 ? axis2 : axis);
  const y = (v: number, on: Axis = axis) => bottom - on.at(v) * tall;
  const baseOf = (on: Axis) => bottom - on.zero * tall;
  const band = (right - left) / n;

  // A scatter chart of number pairs has a horizontal axis of its own.
  const pairs = type === "scatter" && p.x && p.x.filter(finite).length >= 2 ? p.x : null;
  let xAt = (i: number): number | null => left + band * (i + 0.5);
  if (pairs) {
    const [lo, hi] = spread(pairs.filter(finite));
    const xs = niceTicks(lo, hi, Math.max(2, Math.min(7, Math.floor((right - left) / 72))));
    const place = (v: number) => left + 6 + ((v - xs[0]) / (xs[xs.length - 1] - xs[0])) * (right - left - 12);
    xAt = (i) => (finite(pairs[i]) ? place(pairs[i]!) : null);
    tickTexts(xs, {}).forEach((t, i) => svg.append(svgEl("text", { x: Math.min(place(xs[i]), p.right - widthOf(t) / 2), y: bottom + 18, class: "chart-tick", "text-anchor": "middle" }, t)));
  }

  axis.ticks.forEach((t, i) => {
    const at = Math.round(y(t)) + 0.5;
    svg.append(svgEl("line", { x1: left, x2: right, y1: at, y2: at, class: "chart-grid" }),
      svgEl("text", { x: left - 8 - notch, y: at + 3.5, class: "chart-tick", "text-anchor": "end" }, axis.texts[i]));
  });
  axis2?.ticks.forEach((t, i) => svg.append(svgEl("text", { x: right + 8 + notch2, y: Math.round(y(t, axis2!)) + 4, class: "chart-tick" }, axis2!.texts[i])));
  const base = baseOf(axis);
  const axisLine = svgEl("line", { x1: left, x2: right, y1: Math.round(base) + 0.5, y2: Math.round(base) + 0.5, class: "chart-axis" });
  svg.append(axisLine);
  for (const [on, x] of [[broken, left], [broken2, right + 1]] as const) {
    const foot = Math.round(bottom) + 0.5;
    if (on) svg.append(svgEl("path", { d: `M${x - 4} ${foot + 4}l3 -8M${x} ${foot + 4}l3 -8`, class: "chart-break" }));
  }
  if (p.edges) drawEdges(p, p.edges, left, band, bottom);
  else if (!pairs) drawCategories(p, left, band, bottom);

  // Marks never leave the plot when a person chose the axis's ends. Columns and areas stop at its
  // foot; lines and points may touch it.
  const cut = [p.o.min, p.o.max, p.o.right_min, p.o.right_max].some(finite) || p.o.zero === false;
  const air = type === "line" || type === "scatter" ? 6 : 0;
  const clip = `chart-clip-${++clips}`;
  const defs = svgEl("defs", {}), shape = svgEl("clipPath", { id: clip });
  shape.append(svgEl("rect", { x: left - 6, y: p.top - 6, width: right - left + 12, height: bottom - p.top + 6 + air }));
  defs.append(shape);
  const marks = svgEl("g", cut ? { "clip-path": `url(#${clip})` } : {});
  const texts = svgEl("g", {});
  svg.append(defs, marks, texts);
  const tops = labels.map(() => bottom);
  const lift = (i: number, at: number) => { tops[i] = Math.min(tops[i], at); };

  if (type === "column" || type === "combo" || type === "histogram") {
    // The bars of a histogram touch: a hair of surface stands between them.
    const wide = type === "histogram" ? band - (band > 6 ? 1 : 0) : Math.min(band * 0.68, (bars.length > 1 && !stacked ? 28 * bars.length : 56));
    const each = stacked ? wide : wide / Math.max(1, bars.length);
    const gap = !stacked && bars.length > 1 && each > 5 ? 2 : 0;
    labels.forEach((_, i) => {
      const group = svgEl("g", { class: "chart-cat", "data-i": i });
      const x0 = left + band * (i + 0.5) - wide / 2;
      const ends = stacked ? outermost(stacked, i) : null;
      bars.forEach(({ s, k }, slot) => {
        const v = s.values[i], on = axisOf(s);
        if (!finite(v)) return;
        const [from, to] = stacked ? stacked[k][i]! : [0, v];
        const a = stacked ? y(from) : baseOf(on), b = y(to, on);
        const upward = to >= from;
        const x = stacked ? x0 : x0 + slot * each + gap / 2;
        // Two pixels of surface between stacked parts, taken from the end that has another on it.
        const air = ends && !ends.has(k) && Math.abs(a - b) > 4 ? 2 : 0;
        const h = Math.max(v ? (stacked ? 1 : 2) : 0, Math.abs(a - b) - air);
        if (h) group.append(...filled(p, k, svgEl("path", { d: barPath(x, upward ? a - h : a, each - gap, h, ends && !ends.has(k) ? null : upward ? "up" : "down"), class: `chart-fill ${colorOf(s, k)}` })));
        lift(i, Math.min(a, b));
        // Its number stands outside the cut, and goes when the bar's end is out of sight.
        if (barLabels && b >= p.top - 1 && b <= bottom + 1) {
          texts.append(svgEl("text", { x: x + (each - gap) / 2, y: upward ? b - 6 : b + 14, class: "chart-cat chart-value", "data-i": i, "text-anchor": "middle" }, write(s, v)));
          lift(i, b - 18);
        }
      });
      marks.append(group);
    });
    // The lines lie over the axis, so that one near zero is still seen.
    marks.after(axisLine);
    const lines = svgEl("g", cut ? { "clip-path": `url(#${clip})` } : {});
    axisLine.after(lines);
    const dashes = linePlaces(p);
    for (const { s, k } of over) {
      const cls = colorOf(s, k), on = axisOf(s);
      let run: string[] = [];
      // One path for each run of values, so that its dashes run on through the points.
      const end = (last = 0) => { if (run.length === 1) lines.append(svgEl("circle", { cx: xAt(last)!, cy: Number(run[0].split(" ")[1]), r: 3, class: `chart-fill ${cls}` })); if (run.length > 1 && run.some((q) => bottom - Number(q.split(" ")[1]) > 8)) lines.append(svgEl("path", { d: `M${run.join("L")}`, class: "chart-halo" })); if (run.length > 1) lines.append(svgEl("path", { d: `M${run.join("L")}`, class: `chart-line ${cls}${dashOf(dashes[k])}` })); run = []; };
      s.values.forEach((v, i) => {
        if (!finite(v)) { end(i - 1); return; }
        run.push(`${Math.round(xAt(i)! * 100) / 100} ${Math.round(y(v, on) * 100) / 100}`);
        lift(i, y(v, on));
      });
      end(n - 1);
    }
  } else if (type === "scatter") {
    const many = n * series.length > 300;
    series.forEach((s, k) => s.values.forEach((v, i) => {
      const x = xAt(i);
      if (finite(v) && x !== null && (!axis.log || v > 0)) marks.append(pointMark(k, x, y(v), many ? 3 : 4, { class: `chart-dot ${colorOf(s, k)}${many ? " chart-dot-many" : ""}`, "data-i": i, "data-k": k }));
    }));
  } else {
    // The last series first, so the first one lies on top.
    for (let k = series.length - 1; k >= 0; k--) {
      const s = series[k], cls = colorOf(s, k), on = axisOf(s);
      const point = (i: number): [number, number, number] | null => {
        const v = s.values[i];
        if (!finite(v) || (on.log && v <= 0)) return null;
        const part = stacked?.[k][i];
        return [xAt(i)!, y(part ? part[1] : v, on), part ? y(part[0]) : baseOf(on)];
      };
      // Empty values break the line.
      const runs: [number, number, number][][] = [[]];
      for (let i = 0; i < n; i++) {
        const at = point(i);
        if (!at) { if (runs[runs.length - 1].length) runs.push([]); continue; }
        runs[runs.length - 1].push(at);
        lift(i, at[1]);
      }
      const xy = (q: number[], z: number) => `${Math.round(q[0] * 100) / 100} ${Math.round(q[z] * 100) / 100}`;
      for (const run of runs) {
        if (!run.length) continue;
        if (type === "area" && run.length > 1) marks.append(...filled(p, k, svgEl("path", {
          d: `M${run.map((q) => xy(q, 1)).join("L")}L${[...run].reverse().map((q) => xy(q, 2)).join("L")}Z`, class: `chart-area ${cls}${stacked ? " chart-area-stacked" : ""}` })));
        if (run.length > 1) marks.append(svgEl("path", { d: `M${run.map((q) => xy(q, 1)).join("L")}`, class: `chart-line ${cls}${type === "line" ? dashOf(k) : ""}` }));
        else marks.append(svgEl("circle", { cx: run[0][0], cy: run[0][1], r: 3, class: `chart-fill ${cls}` }));
      }
    }
    if (type === "area") marks.after(axisLine);
    if (p.endNames) {
      const ends = series.map((s) => ({ s, y: y(s.values[n - 1]!) })).sort((a, b) => a.y - b.y);
      ends.forEach((e, i) => { if (i && e.y - ends[i - 1].y < 13) e.y = ends[i - 1].y + 13; });
      for (const e of ends) svg.append(svgEl("text", { x: xAt(n - 1)! + 8, y: e.y + 4, class: "chart-end" }, e.s.name));
    }
  }

  // What the pointer is over: the category it is in, or the nearest point of a scatter chart.
  const guide = svgEl("line", { y1: p.top, y2: bottom, class: "chart-guide", visibility: "hidden" });
  const dots = svgEl("g", { "pointer-events": "none" });
  marks.before(guide);
  svg.append(dots);
  hover(p, (px, py) => {
    if (py < p.top - 14 || py > bottom + 20) return null;
    if (type === "scatter") {
      let best: Spot | null = null, near = 24 ** 2;
      series.forEach((s, k) => s.values.forEach((v, i) => {
        const x = xAt(i);
        if (!finite(v) || x === null) return;
        const d = (x - px) ** 2 + (y(v) - py) ** 2;
        if (d < near) { near = d; best = { index: i, series: k, x, y: y(v) - 6, x0: x - 8, x1: x + 8 }; }
      }));
      return best;
    }
    const i = Math.floor((px - left) / band);
    if (i < 0 || i >= n || px < left) return null;
    const x = xAt(i)!, half = type === "histogram" ? band / 2 : type === "column" || type === "combo" ? Math.min(band * 0.68, 56 * (stacked ? 1 : Math.max(1, bars.length))) / 2 : 6;
    return { index: i, x, y: tops[i], x0: x - half, x1: x + half };
  }, (spot) => {
    dots.replaceChildren();
    guide.setAttribute("visibility", spot && (type === "line" || type === "area" || over.length) ? "visible" : "hidden");
    if (!spot || type === "column" || type === "histogram") return;
    const x = type === "scatter" ? spot.x : Math.round(spot.x) + 0.5;
    guide.setAttribute("x1", String(x)); guide.setAttribute("x2", String(x));
    series.forEach((s, k) => {
      const v = s.values[spot.index];
      if (!finite(v) || (axisOf(s).log && v <= 0) || (spot.series !== undefined && spot.series !== k) || (type === "combo" && !s.line)) return;
      dots.append(svgEl("circle", { cx: spot.x, cy: y(stacked?.[k][spot.index]?.[1] ?? v, axisOf(s)), r: type === "scatter" ? 5 : 4, class: `chart-mark ${colorOf(s, k)}` }));
    });
  }, bottom, (i) => {
    const x = xAt(i), k = series.findIndex((s) => finite(s.values[i]));
    return x === null || k < 0 ? null : [x, type === "scatter" ? y(series[k].values[i]!) : (p.top + bottom) / 2];
  });
}
let clips = 0;

/** The series that end a stack in category `i`: the last above zero and the last below. */
function outermost(stack: ([number, number] | null)[][], i: number): Set<number> {
  const ends = new Set<number>();
  for (const up of [true, false]) {
    for (let k = stack.length - 1; k >= 0; k--) {
      const s = stack[k][i];
      if (s && s[0] !== s[1] && s[1] > s[0] === up) { ends.add(k); break; }
    }
  }
  return ends;
}

/** Category names under the plot: all of them when they fit, else shortened or every few. */
function drawCategories(p: Plan, left: number, band: number, bottom: number): void {
  const widest = Math.max(...p.labels.map((l) => widthOf(l)));
  const ordered = p.type === "line" || p.type === "area" || band < 44;
  const room = band - 8;
  const step = widest <= room || !ordered ? 1 : Math.max(1, Math.ceil((Math.min(widest, 120) + 12) / band));
  let taken = -Infinity;
  p.labels.forEach((l, i) => {
    if (i % step) return;
    const text = fit(l, Math.max(room, step * band - 12, 0));
    const x = left + band * (i + 0.5), half = widthOf(text) / 2;
    if (!text) return;
    // The first and last names stay inside the card.
    const at = Math.max(p.left + half, Math.min(x, p.right - half));
    if (at - half < taken + 6) return;
    taken = at + half;
    p.svg.append(svgEl("text", { x: at, y: bottom + 18, class: "chart-tick", "text-anchor": "middle" }, text));
  });
}

/** The ends of a histogram's buckets under the lines between its bars, as many as fit. */
function drawEdges(p: Plan, edges: number[], left: number, band: number, bottom: number): void {
  // Edges between round numbers are written to about a tenth of a bucket.
  const unit = 10 ** (Math.floor(Math.log10(edges[1] - edges[0])) - 1);
  const texts = tickTexts(edges.map((e) => (Math.abs(e / unit - Math.round(e / unit)) < 1e-6 ? e : Number((Math.round(e / unit) * unit).toPrecision(12)))), p.f2), widest = Math.max(...texts.map((t) => widthOf(t)));
  const step = Math.max(1, Math.ceil((widest + 10) / band));
  for (let i = 0; i < edges.length; i += step) {
    const x = left + band * i, half = widthOf(texts[i]) / 2;
    p.svg.append(svgEl("line", { x1: x, x2: x, y1: bottom, y2: bottom + 4, class: "chart-axis" }),
      svgEl("text", { x: Math.min(x, p.right - half), y: bottom + 18, class: "chart-tick", "text-anchor": "middle" }, texts[i]));
  }
}

/** A bar chart: categories down the side, the first one on top. */
function drawBars(p: Plan): void {
  const { svg, labels, series } = p;
  const n = labels.length;
  const stacked = stackingOf(p) !== "none" ? stackOf(p) : null;
  const plotted = (stacked ? heights(p, stacked) : series.flatMap((s) => s.values)).filter(finite);
  const bottom = p.bottom - 20, top = p.top - 4;
  const band = (bottom - top) / n;
  const each = Math.min(band * 0.68, stacked || series.length === 1 ? 32 : 24 * series.length);
  const barLabels = !stacked && (p.o.labels ?? n * series.length <= 12) && each / series.length >= 9;
  const write = labelWriter(plotted, p.f);
  const names = Math.min(Math.max(...labels.map((l) => widthOf(l))), (p.right - p.left) * 0.36);
  const left = p.left + names + 8;
  const axis = valueAxis(p, plotted, (p.right - left) * 0.5);
  const right = p.right - Math.max(barLabels ? Math.max(...plotted.map((v) => widthOf(write(v), TICK, 500))) + 6 : 0, widthOf(axis.texts[axis.texts.length - 1]) / 2);
  const x = (v: number) => left + axis.at(v) * (right - left);
  const base = left + axis.zero * (right - left);
  axis.ticks.forEach((t, i) => {
    const at = Math.round(x(t)) + 0.5;
    svg.append(svgEl("line", { x1: at, x2: at, y1: top, y2: bottom, class: "chart-grid" }),
      svgEl("text", { x: at, y: bottom + 18, class: "chart-tick", "text-anchor": "middle" }, axis.texts[i]));
  });
  const every = Math.max(1, Math.ceil(13 / band));
  const ends0 = labels.map(() => base);
  labels.forEach((l, i) => {
    const mid = top + band * (i + 0.5);
    if (i % every === 0) svg.append(svgEl("text", { x: left - 8, y: mid + 4, class: "chart-tick", "text-anchor": "end" }, fit(l, names + 1)));
    const group = svgEl("g", { class: "chart-cat", "data-i": i });
    const ends = stacked ? outermost(stacked, i) : null;
    const thick = stacked ? each : each / series.length, gap = !stacked && series.length > 1 && thick > 5 ? 2 : 0;
    series.forEach((s, k) => {
      const v = s.values[i];
      if (!finite(v)) return;
      const [from, to] = stacked ? stacked[k][i]! : [0, v];
      const a = stacked ? Math.max(left, Math.min(x(from), right)) : base, b = Math.max(left, Math.min(x(to), right)), onward = to >= from;
      const air = ends && !ends.has(k) && Math.abs(a - b) > 4 ? 2 : 0;
      const w = Math.max(v ? (stacked ? 1 : 2) : 0, Math.abs(a - b) - air);
      const y0 = mid - each / 2 + (stacked ? 0 : k * thick + gap / 2);
      if (w) group.append(...filled(p, k, svgEl("path", { d: barPath(onward ? a : a - w, y0, w, thick - gap, ends && !ends.has(k) ? null : onward ? "right" : "left"), class: `chart-fill ${colorOf(s, k)}` })));
      ends0[i] = Math.max(ends0[i], a, b);
      if (barLabels) group.append(svgEl("text", { x: Math.max(a, b) + 6, y: y0 + (thick - gap) / 2 + 4, class: "chart-value" }, write(v)));
    });
    svg.append(group);
  });
  svg.append(svgEl("line", { x1: Math.round(base) + 0.5, x2: Math.round(base) + 0.5, y1: top, y2: bottom, class: "chart-axis" }));
  // The axis starts above zero: two strokes across its foot say so.
  if (axis.at(0) < 0) svg.append(svgEl("path", { d: `M${left - 4} ${Math.round(bottom) - 1}l8 -3M${left - 4} ${Math.round(bottom) + 3}l8 -3`, class: "chart-break" }));
  hover(p, (px, py) => {
    const i = Math.floor((py - top) / band);
    if (i < 0 || i >= n || px < p.left) return null;
    const mid = top + band * (i + 0.5);
    return { index: i, x: (base + ends0[i]) / 2, y: mid - each / 2, x0: left, x1: ends0[i] };
  }, () => {}, bottom, (i) => [left + 1, top + band * (i + 0.5)]);
}

interface Slice { name: string; value: number; cls: string; index: number }

/** The slices of a pie: at most `max`, the smallest ones together as "Other". */
function slicesOf(p: Plan, max: number): Slice[] {
  const all = p.labels.map((name, index): Slice => ({ name: name || "(empty)", value: p.series[0].values[index] ?? 0, cls: "", index })).filter((s) => finite(s.value) && s.value > 0);
  let kept = all;
  if (all.length > max) {
    const large = new Set([...all].sort((a, b) => b.value - a.value).slice(0, max - 1));
    kept = all.filter((s) => large.has(s));
    const rest = all.filter((s) => !large.has(s));
    kept.push({ name: `Other (${rest.length})`, value: rest.reduce((n, s) => n + s.value, 0), cls: "chart-rest", index: -1 });
  }
  kept.forEach((s, i) => { s.cls ||= seriesColor(i); });
  return kept;
}

function drawPie(p: Plan): void {
  const { svg } = p;
  const top = p.top - 4, height = p.bottom - top, width = p.right - p.left;
  const listed = p.W >= 300 && p.o.legend !== "none";
  const slices = slicesOf(p, listed ? Math.max(2, Math.min(SLICES, Math.floor(height / 20))) : SLICES);
  const total = slices.reduce((n, s) => n + s.value, 0);
  if (!total) { svg.append(svgEl("text", { x: p.W / 2, y: top + height / 2, class: "chart-key", "text-anchor": "middle" }, "A pie chart needs values above zero.")); return; }
  const share = (s: Slice) => `${digits((s.value / total) * 100, 0, 1)}%`;
  const names = listed ? Math.min(Math.max(...slices.map((s) => widthOf(s.name, TEXT))), width * 0.4) : 0;
  const list = listed ? 14 + names + 20 + Math.max(...slices.map((s) => widthOf(share(s), TEXT, 500))) : 0;
  const r = Math.max(20, Math.min(height / 2, (width - (listed ? list + 32 : 0)) / 2));
  // The pie and its list stand in the middle together.
  const start = p.left + Math.max(0, (width - (2 * r + (listed ? 32 + list : 0))) / 2);
  const cx = start + r, cy = top + height / 2;
  const middles: number[] = [];
  let angle = -Math.PI / 2;
  slices.forEach((s, i) => {
    const turn = (s.value / total) * Math.PI * 2, end = angle + turn;
    const at = (a: number) => `${Math.round((cx + r * Math.cos(a)) * 100) / 100} ${Math.round((cy + r * Math.sin(a)) * 100) / 100}`;
    const d = slices.length === 1 ? `M${cx - r} ${cy}a${r} ${r} 0 1 1 ${2 * r} 0a${r} ${r} 0 1 1 ${-2 * r} 0Z` : `M${cx} ${cy}L${at(angle)}A${r} ${r} 0 ${turn > Math.PI ? 1 : 0} 1 ${at(end)}Z`;
    svg.append(svgEl("path", { d, class: `chart-cat chart-slice ${s.cls}`, "data-i": i }));
    middles.push((angle + end) / 2);
    angle = end;
  });
  if (listed) {
    const x = start + 2 * r + 32, y0 = cy - (slices.length * 20) / 2 + 14;
    slices.forEach((s, i) => svg.append(
      svgEl("rect", { x, y: y0 + i * 20 - 8, width: 8, height: 8, rx: 2, class: `chart-fill ${s.cls}` }),
      svgEl("text", { x: x + 14, y: y0 + i * 20, class: "chart-key" }, fit(s.name, names + 1, TEXT)),
      svgEl("text", { x: x + list, y: y0 + i * 20, class: "chart-share", "text-anchor": "end" }, share(s))));
  }
  hover(p, (px, py) => {
    const d = Math.hypot(px - cx, py - cy);
    if (d > r) return null;
    const a = (Math.atan2(py - cy, px - cx) + Math.PI * 2.5) % (Math.PI * 2);
    let sum = 0;
    const i = slices.findIndex((s) => (sum += (s.value / total) * Math.PI * 2) >= a);
    if (i < 0) return null;
    const x = cx + r * Math.cos(middles[i]), y = cy + r * Math.sin(middles[i]);
    return { index: i, x, y: Math.min(y, cy), x0: x, x1: x };
  }, () => {}, p.bottom, (i) => (i < slices.length ? [cx + (r / 2) * Math.cos(middles[i]), cy + (r / 2) * Math.sin(middles[i])] : null), (spot) => {
    const s = slices[spot.index];
    return { head: s.name, rows: [{ cls: s.cls, name: p.series[0].name, value: `${fullText(s.value, p.f, p.o.unit)} · ${share(s)}` }] };
  });
}

// ------------------------------------------------------------------ tooltip

interface Tip { head: string; rows: { cls: string; name: string; value: string }[]; total?: string }

function tipOf(p: Plan, spot: Spot): Tip {
  const { series, labels } = p;
  const shown = series.map((s, k) => ({ s, k })).filter(({ k }) => spot.series === undefined || spot.series === k);
  const stacking = stackingOf(p);
  const sum = shown.reduce((n, { s }) => n + (s.values[spot.index] ?? 0), 0);
  const rows = shown.map(({ s, k }) => {
    const v = s.values[spot.index];
    const part = stacking === "percent" && finite(v) && sum ? ` · ${digits((v / sum) * 100, 0, 1)}%` : "";
    // Its own percent or money sign, also when the axis is shared and has none.
    const own = s.right ? p.f2 : p.f, f: NumberStyle = { percent: own.percent || s.format?.percent, prefix: own.prefix ?? s.format?.prefix };
    return { cls: colorOf(s, k), name: s.name, value: finite(v) ? fullText(v, f, s.right ? p.o.right_unit : p.o.unit) + part : "–" };
  });
  if (rows.length > 10) rows.splice(9, rows.length, { cls: "", name: `and ${series.length - 9} more`, value: "" });
  return { head: labels[spot.index] || "(empty)", rows, ...(stacking !== "none" ? { total: fullText(sum, p.f, p.o.unit) } : {}) };
}

/** Follow the pointer: `find` says what is under it, `mark` shows it on the chart, and the
 *  tooltip stands above it, or beside it when there is no room; never over the title. */
function hover(p: Plan, find: (x: number, y: number) => Spot | null, mark: (spot: Spot | null) => void, floor: number, place: (index: number) => [number, number] | null, tip = (spot: Spot) => tipOf(p, spot)): void {
  const { svg, card } = p;
  let shown: string | null = null, box: HTMLElement | null = null;
  const show = (spot: Spot | null) => {
    const key = spot ? `${spot.index}:${spot.series ?? ""}` : null;
    if (key === shown) return;
    shown = key;
    box?.remove();
    box = null;
    for (const g of svg.querySelectorAll<SVGElement>(".chart-cat")) g.classList.toggle("chart-dim", !!spot && g.getAttribute("data-i") !== String(spot.index));
    mark(spot);
    if (!spot) return;
    const t = tip(spot);
    box = el("div", { class: "chart-tip", "aria-hidden": "true" }, el("div", { class: "chart-tip-head" }, t.head),
      ...t.rows.map((r) => el("div", { class: "chart-tip-row" }, el("i", { class: r.cls }), el("span", {}, r.name), el("b", {}, r.value))),
      t.total ? el("div", { class: "chart-tip-row chart-tip-total" }, el("i", {}), el("span", {}, "Total"), el("b", {}, t.total)) : null);
    card.append(box);
    // From the drawing's units to the card's: the drawing may be scaled to fit its box.
    const outer = card.getBoundingClientRect(), m = svg.getScreenCTM();
    const zoom = outer.width / (card.offsetWidth || 1) || 1;
    if (!m) return;
    const at = (x: number, y: number) => { const q = new DOMPoint(x, y).matrixTransform(m); return { x: (q.x - outer.left) / zoom, y: (q.y - outer.top) / zoom }; };
    const w = box.offsetWidth, h = box.offsetHeight, W = card.offsetWidth;
    const head = at(0, p.top - 12).y, over = at(spot.x, spot.y);
    let left = over.x - w / 2, top = over.y - h - 10;
    if (top < head) {
      const a = at(spot.x0, 0).x, b = at(spot.x1, 0).x;
      left = b + 10 + w <= W - 4 || a - 10 - w < 4 ? b + 10 : a - 10 - w;
      top = Math.max(head, Math.min(over.y, at(0, floor).y - h));
    }
    box.style.left = `${Math.round(Math.max(4, Math.min(left, W - w - 4)))}px`;
    box.style.top = `${Math.round(top)}px`;
  };
  svg.addEventListener("pointermove", (e) => {
    const m = svg.getScreenCTM();
    if (!m || e.buttons) { show(null); return; }
    const q = new DOMPoint(e.clientX, e.clientY).matrixTransform(m.inverse());
    show(find(q.x, q.y));
  });
  // With keys: one category at a time, read aloud as it is shown.
  const said = el("span", { class: "sr-only", role: "status" });
  card.append(said);
  let at = -1;
  steppers.set(card, (by) => {
    if (!by) { at = -1; said.textContent = ""; show(null); return; }
    const n = p.labels.length;
    for (let tries = 0; tries < n; tries++) {
      at = at < 0 ? (by > 0 ? 0 : n - 1) : (at + by + n) % n;
      const q = place(at), spot = q && find(q[0], q[1]);
      if (!spot) continue;
      show(spot);
      const t = tip(spot);
      said.textContent = `${t.head}: ${t.rows.map((r) => `${r.name} ${r.value}`).join(", ")}`;
      return;
    }
  });
  svg.addEventListener("pointerleave", () => show(null));
  svg.addEventListener("pointerdown", () => show(null));
}

const steppers = new WeakMap<Element, (by: number) => void>();

/** Move a drawn chart's readout to the next (or previous) category; 0 takes it away. */
export function stepChart(within: HTMLElement, by: number): void {
  const card = within.querySelector(".chart-card");
  if (card) steppers.get(card)?.(by);
}

/** The charted values as a table (visually hidden unless asked for). */
function valueTable(labels: string[], series: Series[]): HTMLElement {
  return el("table", { class: "chart-values sr-only", "aria-label": "Chart values" },
    el("thead", {}, el("tr", {}, el("th", {}, "Category"), ...series.map((s) => el("th", {}, s.name)))),
    el("tbody", {}, ...labels.map((l, i) => el("tr", {}, el("th", {}, l), ...series.map((s) => el("td", {}, finite(s.values[i]) ? String(s.values[i]) : ""))))));
}

// ------------------------------------------------------------------ choosing a type

const MONTH = /^(jan|feb|mar|apr|may|june?|july?|aug|sept?|oct|nov|dec|january|february|march|april|august|september|october|november|december)\b/i;

/** Labels that stand for moments in time: dates, months, quarters, years. */
function timeLike(labels: string[]): boolean {
  const filled = labels.filter(Boolean);
  return filled.length >= 3 && filled.every((l) => MONTH.test(l) || /^\d{4}[-/.]\d{1,2}([-/.]\d{1,2})?/.test(l) || /^\d{1,2}[-/.]\d{1,2}[-/.]\d{2,4}/.test(l) || /^(19|20)\d\d$/.test(l) || /^(Q[1-4]|H[12]|W(eek)?\s?\d+)\b/i.test(l));
}

/** The type a person most likely wants for these values. */
export function suggestType(data: ChartData): ChartType {
  const { labels, x } = data;
  if (timeLike(labels)) return labels.length > 4 || data.series.length > 1 ? "line" : "column";
  // Two measured columns, not a numbered list, are pairs.
  if (x && x.length >= 5 && x.every(finite) && !x.every((v, i) => !i || v! - x[i - 1]! === 1)) return "scatter";
  const longest = Math.max(0, ...labels.map((l) => l.length));
  return data.series.length === 1 && ((labels.length > 12 && labels.length <= 30) || (longest > 14 && labels.length <= 30)) ? "bar" : "column";
}

// ------------------------------------------------------------------ histogram

/** The most buckets a histogram has. */
export const MAX_BINS = MAX_CATEGORIES;

/** Numbers sorted into buckets of one width. Each holds its start and not its end; the last one
 *  holds both. Throws, in words for the person, when the options make too many. */
export function histogramOf(values: number[], o: ChartOptions, format: NumberStyle = {}): Pick<ChartData, "labels" | "edges"> & { counts: number[] } {
  if (!values.length) return { labels: [], edges: [], counts: [] };
  let lo = Infinity, hi = -Infinity, whole = true;
  for (const v of values) { lo = Math.min(lo, v); hi = Math.max(hi, v); whole &&= Number.isInteger(v); }
  let size: number, from = lo, count: number;
  const span = hi - lo || (whole ? 1 : Math.abs(lo) || 1);
  if (finite(o.bin_size) && o.bin_size > 0) {
    size = o.bin_size;
    from = Math.floor(lo / size + 1e-9) * size;
    count = Math.max(1, Math.ceil((hi - from) / size - 1e-9));
    // A largest value that stands on an edge starts a bucket of its own size only for whole numbers.
    if (whole && Number.isInteger(size) && from + count * size <= hi) count++;
  } else if (finite(o.bins) && o.bins >= 1) {
    count = Math.round(o.bins);
    size = span / count;
  } else {
    const wanted = Math.max(5, Math.min(24, Math.ceil(Math.log2(values.length)) + 1));
    size = rounds(span / wanted, [1, 2, 5]).next().value!;
    if (whole) size = Math.max(1, Math.ceil(size - 1e-9));
    from = Math.floor(lo / size + 1e-9) * size;
    count = Math.max(1, Math.ceil((hi - from) / size - 1e-9));
    if (whole && from + count * size <= hi) count++;
  }
  if (count > MAX_BINS) throw new Error(`That makes ${digits(count, 0, 0)} buckets, and a histogram has at most ${MAX_BINS}. Choose a larger bucket size.`);
  const counts = Array.from({ length: count }, () => 0);
  for (const v of values) counts[Math.max(0, Math.min(count - 1, Math.floor((v - from) / size + 1e-9)))]++;
  return { counts, ...bucketNames({ from, size, count, high: hi, whole }, format) };
}

/** What the buckets are called, and their edges where they are drawn on the axis. */
export function bucketNames({ from, size, count, high: hi, whole }: { from: number; size: number; count: number; high: number; whole: boolean }, format: NumberStyle = {}): Pick<ChartData, "labels" | "edges"> {
  const edges = Array.from({ length: count + 1 }, (_, i) => Number((from + i * size).toPrecision(12)));
  const units = whole && edges.every(Number.isInteger), text = (v: number) => fullText(v, format);
  const labels = edges.slice(1).map((_, i) => {
    const a = edges[i], b = edges[i + 1];
    // Whole numbers: 10 to 19, unless the last bucket holds its end too.
    if (units && !(i === count - 1 && hi >= b)) return b - 1 === a ? text(a) : `${text(a)} to ${text(b - 1)}`;
    return i === count - 1 ? `${text(a)} to ${text(b)}` : `${text(a)} to under ${text(b)}`;
  });
  // Buckets of one whole number each are named under their bars.
  return { labels, edges: units && size === 1 && hi < from + count ? undefined : edges };
}
