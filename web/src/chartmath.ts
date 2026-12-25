// The arithmetic under charts: trendlines, error bars, boxes, and lines that curve. No drawing.

import type { ErrorBars, Trend } from "./protocol";

export type Num = number | null;
const finite = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);

// ------------------------------------------------------------------ trendlines

export interface Fitted {
  /** The line's value at `x`; null where it has none (a logarithm left of zero). */
  at(x: number): number | null;
  /** "y = 2.1x + 3", and how well it fits; a moving average has neither. */
  equation?: string;
  r2?: number;
  /** A moving average is a value for some of the points, not a curve. */
  points?: [number, number][];
}

/** A coefficient with four digits that count. */
function coefficient(v: number): string {
  const a = Math.abs(v);
  if (a !== 0 && (a < 1e-3 || a >= 1e7)) return a.toExponential(3).replace(/\.?0+e/, "e").replace("e+", "e");
  return a.toLocaleString("en-US", { maximumSignificantDigits: Math.max(4, Math.ceil(Math.log10(a || 1))), useGrouping: false });
}
const sign = (v: number, first = false) => (v < 0 ? (first ? "−" : " − ") : first ? "" : " + ");
const RAISED = ["", "", "²", "³", "⁴", "⁵", "⁶"];

/** Least squares of a polynomial of `order`, over x moved and scaled to -1..1 to keep the sums
 *  in range. Returns the coefficients in x itself, lowest power first, or null. */
function polynomial(xs: number[], ys: number[], order: number): { at: (x: number) => number; c: number[] } | null {
  const lo = Math.min(...xs), hi = Math.max(...xs), mid = (lo + hi) / 2, half = (hi - lo) / 2;
  if (!half || new Set(xs).size <= order) return null;
  const n = order + 1, m = Array.from({ length: n }, () => new Array<number>(n + 1).fill(0));
  xs.forEach((x, k) => {
    const u = (x - mid) / half, powers = [1];
    for (let i = 1; i < 2 * n; i++) powers.push(powers[i - 1] * u);
    for (let i = 0; i < n; i++) { for (let j = 0; j < n; j++) m[i][j] += powers[i + j]; m[i][n] += powers[i] * ys[k]; }
  });
  for (let i = 0; i < n; i++) {
    let best = i;
    for (let r = i + 1; r < n; r++) if (Math.abs(m[r][i]) > Math.abs(m[best][i])) best = r;
    [m[i], m[best]] = [m[best], m[i]];
    if (Math.abs(m[i][i]) < 1e-12) return null;
    for (let r = 0; r < n; r++) if (r !== i) { const f = m[r][i] / m[i][i]; for (let j = i; j <= n; j++) m[r][j] -= f * m[i][j]; }
  }
  const scaled = m.map((row, i) => row[n] / row[i]);
  // Back to x: ((x - mid) / half)^i, multiplied out.
  const c = new Array<number>(n).fill(0);
  let term = [1];
  for (let i = 0; i < n; i++) {
    term.forEach((t, j) => { c[j] += scaled[i] * t; });
    const next = new Array<number>(term.length + 1).fill(0);
    term.forEach((t, j) => { next[j] -= (t * mid) / half; next[j + 1] += t / half; });
    term = next;
  }
  return { at: (x) => { const u = (x - mid) / half; return scaled.reduceRight((sum, k) => sum * u + k, 0); }, c };
}

const written = (c: number[]): string => {
  // Beside the largest one, this is nothing but rounding.
  const top = Math.max(...c.map(Math.abs));
  const parts = c.map((v, i) => ({ v, i })).filter(({ v }) => Math.abs(v) > top * 1e-12).reverse();
  if (!parts.length) return "y = 0";
  return `y = ${parts.map(({ v, i }, k) => `${sign(v, !k)}${i && Math.abs(Math.abs(v) - 1) < 1e-12 ? "" : coefficient(v)}${i ? `x${RAISED[i]}` : ""}`).join("")}`;
};

/** How much of the spread of `ys` the line explains. */
function explained(xs: number[], ys: number[], at: (x: number) => number): number {
  const mean = ys.reduce((a, b) => a + b, 0) / ys.length;
  const all = ys.reduce((n, y) => n + (y - mean) ** 2, 0), left = ys.reduce((n, y, i) => n + (y - at(xs[i])) ** 2, 0);
  return all ? 1 - left / all : 1;
}

/** Fit a trendline to points. A text says why there is none. */
export function fitTrend(t: Pick<Trend, "kind" | "order" | "period">, x: Num[], y: Num[]): Fitted | string {
  const points = x.map((v, i) => [v, y[i]] as const).filter((p): p is readonly [number, number] => finite(p[0]) && finite(p[1])).sort((a, b) => a[0] - b[0]);
  const xs = points.map((p) => p[0]), ys = points.map((p) => p[1]);
  if (t.kind === "moving_average") {
    const by = t.period ?? 2;
    if (points.length < by) return `A moving average of ${by} needs at least ${by} values`;
    const out: [number, number][] = [];
    for (let i = by - 1; i < points.length; i++) out.push([xs[i], ys.slice(i - by + 1, i + 1).reduce((a, b) => a + b, 0) / by]);
    const known = new Map(out);
    return { at: (v) => known.get(v) ?? null, points: out };
  }
  const few = "A trendline needs at least two different points";
  if (points.length < 2) return few;
  if (t.kind === "linear" || t.kind === "polynomial") {
    const order = t.kind === "linear" ? 1 : t.order ?? 2, fit = polynomial(xs, ys, order);
    if (!fit) return order > 1 ? `A trendline of order ${order} needs at least ${order + 1} different points` : few;
    return { at: fit.at, equation: written(fit.c), r2: explained(xs, ys, fit.at) };
  }
  // The others are straight lines through logarithms, as other spreadsheets fit them.
  const byX = t.kind !== "exponential", byY = t.kind !== "logarithmic";
  if (byX && xs[0] <= 0) return "This trendline needs horizontal values above zero";
  if (byY && ys.some((v) => v <= 0)) return "This trendline needs values above zero";
  const u = byX ? xs.map(Math.log) : xs, v = byY ? ys.map(Math.log) : ys, line = polynomial(u, v, 1);
  if (!line) return few;
  const [a, b] = line.c, r2 = explained(u, v, line.at), value = (z: number) => a + b * (byX ? Math.log(z) : z);
  const at = (z: number) => (byX && z <= 0 ? null : byY ? Math.exp(value(z)) : value(z));
  const equation = t.kind === "logarithmic" ? `y = ${sign(b, true)}${coefficient(b)} ln(x)${sign(a)}${coefficient(a)}`
    : t.kind === "power" ? `y = ${coefficient(Math.exp(a))}x^${sign(b, true)}${coefficient(b)}` : `y = ${coefficient(Math.exp(a))}e^(${sign(b, true)}${coefficient(b)}x)`;
  return { at, equation, r2 };
}

/** R² as it is written: four decimals, never rounded up to a perfect 1. */
export const r2Text = (r2: number): string => `R² = ${(r2 < 1 - 1e-12 ? Math.min(r2, 0.9999) : 1).toFixed(4).replace(/\.?0+$/, "") || "0"}`;

// ------------------------------------------------------------------ error bars

/** How far the bars reach over and under each value (never less than zero). */
export function errorSizes(e: ErrorBars, values: Num[], cells?: { plus?: Num[]; minus?: Num[] }): { plus: number; minus: number }[] {
  const known = values.filter(finite), n = known.length;
  const mean = known.reduce((a, b) => a + b, 0) / (n || 1);
  const deviation = n > 1 ? Math.sqrt(known.reduce((s, v) => s + (v - mean) ** 2, 0) / (n - 1)) : 0;
  const amount = e.amount ?? (e.kind === "percent" ? 5 : 1);
  return values.map((v, i) => {
    let plus = 0, minus = 0;
    if (!finite(v)) return { plus, minus };
    if (e.kind === "custom") { plus = Math.abs(cells?.plus?.[i] ?? 0); minus = Math.abs(cells?.minus?.[i] ?? 0); }
    else plus = minus = e.kind === "fixed" ? amount : e.kind === "percent" ? (Math.abs(v) * amount) / 100 : e.kind === "deviation" ? deviation * amount : (deviation / Math.sqrt(n || 1)) * amount;
    return { plus: e.side === "minus" ? 0 : plus, minus: e.side === "plus" ? 0 : minus };
  });
}

// ------------------------------------------------------------------ boxes

export interface BoxShape { count: number; q1: number; median: number; q3: number; mean: number; low: number; high: number; outside: number; far: number[] }

/** The quarters of some numbers, by the same rules as the server (`chartdata.rs`). */
export function boxOf(values: number[]): BoxShape | null {
  const v = [...values].sort((a, b) => a - b), n = v.length;
  if (!n) return null;
  const at = (p: number) => { const k = p * (n - 1), i = Math.floor(k); return i + 1 < n ? v[i] + (v[i + 1] - v[i]) * (k - i) : v[i]; };
  const q1 = at(0.25), q3 = at(0.75), reach = 1.5 * (q3 - q1);
  const inside = v.filter((x) => x >= q1 - reach && x <= q3 + reach), far = v.filter((x) => x < q1 - reach || x > q3 + reach);
  return { count: n, q1, median: at(0.5), q3, mean: v.reduce((a, b) => a + b, 0) / n, low: inside[0] ?? q1, high: inside[inside.length - 1] ?? q3, outside: far.length, far };
}

// ------------------------------------------------------------------ curves

const r2d = (v: number) => Math.round(v * 100) / 100;

/** A path through points in order of x: straight, or a curve that never passes the values it
 *  connects (its slope is limited at each point). */
export function linePath(points: [number, number][], smooth = false): string {
  const xy = (p: [number, number]) => `${r2d(p[0])} ${r2d(p[1])}`;
  if (!smooth || points.length < 3) return `M${points.map(xy).join("L")}`;
  const n = points.length, d: number[] = [], m: number[] = [];
  for (let i = 0; i < n - 1; i++) d.push((points[i + 1][1] - points[i][1]) / (points[i + 1][0] - points[i][0] || 1e-9));
  m.push(d[0]);
  for (let i = 1; i < n - 1; i++) m.push(d[i - 1] * d[i] <= 0 ? 0 : (2 * d[i - 1] * d[i]) / (d[i - 1] + d[i]));
  m.push(d[n - 2]);
  let out = `M${xy(points[0])}`;
  for (let i = 0; i < n - 1; i++) {
    const h = (points[i + 1][0] - points[i][0]) / 3;
    out += `C${r2d(points[i][0] + h)} ${r2d(points[i][1] + m[i] * h)} ${r2d(points[i + 1][0] - h)} ${r2d(points[i + 1][1] - m[i + 1] * h)} ${xy(points[i + 1])}`;
  }
  return out;
}

// ------------------------------------------------------------------ number formats

/** A number written by a cell's number format (`#,##0.0`, `$0.00`, `0%`, `0.0,"k"`, two sections
 *  for positive and negative numbers), or null when the format is not one of numbers. */
export function writeNumber(code: string, v: number): string | null {
  const sections = code.split(/;(?=(?:[^"]*"[^"]*")*[^"]*$)/), pick = v < 0 && sections[1] !== undefined ? 1 : !v && sections[2] !== undefined ? 2 : 0;
  // Words in quotes and after a backslash stay as they are; colours and conditions are left out.
  const words: string[] = [], keep = (w: string) => `\u0001${words.push(w) - 1}\u0002`;
  const text = sections[pick].replace(/"([^"]*)"|\\(.)/g, (_, a, b) => keep(a ?? b)).replace(/\[\$([^\]-]*)[^\]]*\]/g, (_, s) => keep(s)).replace(/\[[^\]]*\]/g, "").replace(/_./g, " ").replace(/\*./g, "");
  const back = (s: string) => s.replace(/\u0001(\d+)\u0002/g, (_, i) => words[Number(i)]);
  const at = /[#0?][#0?,.]*(?:[eE][+-]0+)?/.exec(text);
  if (!at) return sections.length > 1 ? back(text) : null;
  const before = text.slice(0, at.index), after = text.slice(at.index + at[0].length);
  if (/[a-z@]/i.test((before + after).replace(/\u0001\d+\u0002/g, ""))) return null;
  let n = Math.abs(v);
  for (const c of before + after) if (c === "%") n *= 100;
  const digits = at[0], exponent = /[eE][+-](0+)$/.exec(digits), plain = digits.replace(/[eE].*$/, "");
  const scale = /,+$/.exec(plain.replace(/\..*$/, "")) ?? /,+$/.exec(plain);
  if (scale) n /= 1000 ** scale[0].length;
  const [whole, part = ""] = plain.replace(/,+$/, "").split("."), least = (part.match(/0/g) ?? []).length, most = part.replace(/[^#0?]/g, "").length;
  let body: string;
  if (exponent) { const [m, e] = n.toExponential(most).split("e"); body = `${m}E${e[0]}${e.slice(1).padStart(exponent[1].length, "0")}`; }
  else body = n.toLocaleString("en-US", { minimumIntegerDigits: Math.max(1, Math.min(21, (whole.match(/0/g) ?? []).length)), minimumFractionDigits: Math.min(20, least), maximumFractionDigits: Math.min(20, most), useGrouping: whole.replace(/,+$/, "").includes(",") });
  // A negative section writes its own sign.
  const minus = v < 0 && pick === 0 && /[1-9]/.test(body) ? "−" : "";
  return `${minus}${back(before)}${body}${back(after)}`;
}
