// The chart kinds with a shape of their own: waterfall, funnel, treemap, sunburst, radar, stock,
// box, pareto and gauge. They share the plan, the axes, the labels and the readout of charts.ts.

import {
  barPath, colorOf, dashOf, digits, drawCategories, finite, fit, fullText, hover, INSIDE, LabelLayer, labelWriter, niceTicks, pointMark, sayParts, seriesColor, svgEl, tickTexts, valueAxis, widthOf,
  type Axis, type NumberStyle, type Plan, type Spot, type Tip,
} from "./charts";
import type { LabelPart } from "./protocol";

/** An entry of the legend that is not simply a series. */
export interface KindKey { name: string; cls: string; line?: boolean; /** Its texture, as a series has one. */ at?: number; /** A sign in place of a swatch, or a round point. */ glyph?: string; dot?: boolean }

const DRAW: Record<string, (p: Plan) => void> = { waterfall, funnel, treemap, sunburst, radar, stock, box, pareto, gauge };
export const isKind = (type: string): boolean => type in DRAW;
export function drawKind(p: Plan): void { DRAW[p.type](p); }

const UP = "chart-c0", DOWN = "chart-c2", WHOLE = "chart-c5";

/** The colour of a rise: the one a person chose for the series, if any. */
const rise = (p: Plan) => (p.o.colors?.[p.series[0].at ?? 0] ? colorOf(p.series[0], 0) : UP);

/** The legends of these kinds; one of a single entry is not shown. */
export const KEYED: Record<string, ((p: Plan) => KindKey[]) | undefined> = {
  waterfall: (p) => { const steps = waterSteps(p); return [{ name: "Increase", cls: rise(p) }, { name: "Decrease", cls: DOWN }, ...(steps.some((s) => s?.total) ? [{ name: "Total", cls: WHOLE }] : [])]; },
  funnel: () => [], treemap: () => [], sunburst: () => [], gauge: () => [],
  radar: (p) => p.series.map((s, k) => ({ name: s.name, cls: `${colorOf(s, k)}${dashOf(k)}`, line: true })),
  stock: (p) => (stockParts(p)?.open === undefined ? [] : [{ name: "Rise (hollow)", cls: `${UP} chart-hollow` }, { name: "Fall (filled)", cls: DOWN }]),
  box: (p) => [...(p.series.length > 1 ? p.series.map((s, k) => ({ name: s.name, cls: colorOf(s, k) })) : [{ name: "Middle half", cls: `chart-tile ${colorOf(p.series[0], 0)}` }]), { name: "Median", cls: "chart-median", line: true },
    ...(p.o.mean !== false ? [{ name: "Mean", cls: "", glyph: "×" }] : []), ...(p.o.outliers !== false && p.data.boxes?.some((all) => all.some((b) => b?.far.length)) ? [{ name: "Far value", cls: colorOf(p.series[0], 0), dot: true }] : [])],
  pareto: (p) => [{ name: p.series[0].name, cls: colorOf(p.series[0], 0) }, { name: "Running share (right axis)", cls: "chart-c1", line: true }],
};

const n2 = (v: number) => Math.round(v * 100) / 100;
/** A sentence in place of the chart. The sheet shows it with the ways on (`sheetcharts.ts`). */
export function say(p: Plan, text: string): void {
  p.svg.setAttribute("data-needs", text);
  p.svg.append(svgEl("text", { x: p.W / 2, y: (p.top + p.bottom) / 2, class: "chart-key", "text-anchor": "middle" }, fit(text, p.W - 2 * p.pad, 12)));
}
/** Fields of a wider plan: the readout steps through `names`. */
const listed = (p: Plan, names: string[]): Plan => ({ ...p, labels: names });

interface Field { axis: Axis; left: number; right: number; top: number; bottom: number; band: number; y(v: number): number; x(i: number): number; marks: SVGGElement; texts: LabelLayer }

/** Values up the side and categories along the bottom, as column charts have them. */
function field(p: Plan, values: number[], rightRoom = 0): Field {
  // Numbers over the marks need room under the title.
  if (p.o.labels ?? p.type !== "stock") p.top += 10;
  const { svg, o } = p, bottom = p.bottom - 20, tall = bottom - p.top;
  // An axis that starts above zero is marked at its foot, as in column charts.
  const axis = valueAxis(p, values, tall), notch = !axis.log && axis.at(0) < 0 ? 6 : 0, left = p.left + Math.max(...axis.texts.map((t) => widthOf(t))) + 8 + notch, right = p.right - rightRoom;
  const band = (right - left) / p.labels.length, y = (v: number) => bottom - axis.at(v) * tall;
  const line = (at: number, cls: string) => svgEl("line", { x1: left, x2: right, y1: Math.round(at) + 0.5, y2: Math.round(at) + 0.5, class: cls });
  if (o.grid_category) for (let i = 0; i <= p.labels.length; i++) if (band >= 8 || i % Math.ceil(8 / band) === 0) svg.append(svgEl("line", { x1: Math.round(left + band * i) + 0.5, x2: Math.round(left + band * i) + 0.5, y1: p.top, y2: bottom, class: "chart-grid" }));
  if (o.grid_minor && !axis.log) axis.ticks.slice(1).forEach((t, i) => svg.append(line(y((t + axis.ticks[i]) / 2), "chart-grid chart-grid-minor")));
  axis.ticks.forEach((t, i) => {
    if (o.grid_value !== false) svg.append(line(y(t), "chart-grid"));
    svg.append(svgEl("text", { x: left - 8 - notch, y: Math.round(y(t)) + 4, class: "chart-tick", "text-anchor": "end" }, axis.texts[i]));
  });
  if (notch) svg.append(svgEl("path", { d: `M${n2(left - 4)} ${Math.round(bottom) + 4.5}l3 -8M${n2(left)} ${Math.round(bottom) + 4.5}l3 -8`, class: "chart-break" }));
  drawCategories(p, left, band, bottom);
  // Marks stay in the plot when a person chose the ends of the axis.
  const clip = `${p.key}-field`, defs = svgEl("defs", {}), shape = svgEl("clipPath", { id: clip });
  shape.append(svgEl("rect", { x: left, y: p.top - 6, width: right - left, height: tall + 7 }));
  defs.append(shape);
  const marks = svgEl("g", { "clip-path": `url(#${clip})` }), texts = svgEl("g", { "pointer-events": "none" });
  svg.append(defs, marks, line(bottom - axis.zero * tall, "chart-axis"), texts);
  return { axis, left, right, top: p.top, bottom, band, y, x: (i) => left + band * (i + 0.5), marks, texts: new LabelLayer(texts, left - 4, right + 4, p.top - 16, bottom) };
}

/** The readout of kinds with categories along the bottom. */
function follow(p: Plan, f: Field, tops: number[], half: number, tip: (i: number) => Tip): void {
  const n = p.labels.length;
  hover(p, (px, py) => {
    const i = Math.floor((px - f.left) / f.band);
    return py < f.top - 14 || py > f.bottom + 20 || px < f.left || i < 0 || i >= n ? null : { index: i, x: f.x(i), y: tops[i], x0: f.x(i) - half, x1: f.x(i) + half };
  }, () => {}, f.bottom, (i) => [f.x(i), (f.top + f.bottom) / 2], (spot) => tip(spot.index));
}

const partsOf = (p: Plan, usual: LabelPart[]): LabelPart[] => p.o.label_show ?? usual;
const shared = (part: number) => `${digits(part * 100, 0, 1)}%`;

// ------------------------------------------------------------------ waterfall

interface WaterStep { from: number; to: number; total: boolean }

/** Each value as a step from the sum so far. A total stands on zero, and the steps after it go on
 *  from there. With no totals chosen, a last category that is named so and holds the sum is one. */
function waterSteps(p: Plan): (WaterStep | null)[] {
  let sum = 0;
  const values = p.series[0].values, chosen = p.o.totals;
  return p.labels.map((name, i) => {
    const v = values[i];
    if (!finite(v)) return null;
    const total = chosen ? chosen.includes(i) : i > 0 && i === p.labels.length - 1 && /^(grand |net )?(total|sum|end|balance|closing)/i.test(name) && Math.abs(v - sum) <= Math.max(Math.abs(v), 1) * 1e-6;
    const step = total ? { from: 0, to: v, total } : { from: sum, to: sum + v, total };
    sum = step.to;
    return step;
  });
}

function waterfall(p: Plan): void {
  const steps = waterSteps(p), s = p.series[0], write = labelWriter(s.values.filter(finite), p.f);
  const f = field(p, [0, ...steps.flatMap((q) => (q ? [q.from, q.to] : []))]), wide = Math.min(f.band * 0.68, 56), tops = p.labels.map(() => f.bottom);
  const signed = (v: number, total: boolean) => (total || v <= 0 ? "" : "+") + write(v);
  let before: { x: number; y: number } | null = null;
  const all = s.values.reduce<number>((n, v, i) => n + (steps[i]?.total ? 0 : Math.abs(v ?? 0)), 0) || 1;
  steps.forEach((q, i) => {
    if (!q) return;
    const v = s.values[i]!, a = f.y(q.from), b = f.y(q.to), up = q.to >= q.from, x0 = f.x(i) - wide / 2;
    if (before) f.marks.append(svgEl("line", { x1: before.x, x2: x0, y1: Math.round(before.y) + 0.5, y2: Math.round(before.y) + 0.5, class: "chart-link" }));
    const cls = q.total ? WHOLE : up ? rise(p) : DOWN, h = Math.max(v ? 2 : 1, Math.abs(a - b));
    f.marks.append(svgEl("g", { class: "chart-cat", "data-i": i }));
    f.marks.lastElementChild!.append(svgEl("path", { d: barPath(x0, Math.min(a, b), wide, h, q.total ? (up ? "up" : "down") : null), class: `chart-fill ${cls}` }));
    before = { x: x0 + wide, y: b };
    tops[i] = Math.min(a, b);
    if (p.o.labels ?? p.labels.length <= 16) {
      const text = p.o.label_show ? sayParts(p, p.o.label_show, { series: s.name, category: p.labels[i], value: v, percent: Math.abs(v) / all }, write) : p.o.label_format ? sayParts(p, ["value"], { series: "", category: "", value: v, percent: null }, write) : signed(v, q.total);
      const place = p.o.label_place, centre = place === "center" || place === "inside" || place === "base";
      if (centre) { if (h >= 12) f.texts.put(text, f.x(i), (a + b) / 2 + 4, "middle", i); }
      else f.texts.put(text, f.x(i), up ? Math.min(a, b) - 6 : Math.max(a, b) + 14, "middle", i) || f.texts.put(text, f.x(i), Math.min(a, b) - 6, "middle", i);
    }
  });
  follow(p, f, tops, wide / 2, (i) => {
    const q = steps[i], v = s.values[i];
    if (!q || !finite(v)) return { head: p.labels[i] || "(empty)", rows: [{ cls: "", name: s.name, value: "–" }] };
    return { head: p.labels[i] || "(empty)", rows: [{ cls: q.total ? WHOLE : v >= 0 ? rise(p) : DOWN, name: q.total ? "Total" : v >= 0 ? "Increase" : "Decrease", value: fullText(v, p.f, p.o.unit) }, ...(q.total ? [] : [{ cls: "", name: "After it", value: fullText(q.to, p.f, p.o.unit) }])] };
  });
}

// ------------------------------------------------------------------ funnel

function funnel(p: Plan): void {
  const s = p.series[0], all = p.labels.map((name, i) => ({ name: name || "(empty)", v: s.values[i] })).filter((q): q is { name: string; v: number } => finite(q.v) && q.v > 0);
  if (!all.length) { say(p, "A funnel chart needs values above zero."); return; }
  const most = Math.floor((p.bottom - p.top + 4) / 18), rows = all.slice(0, Math.max(1, most));
  // Few parts stand in the middle of the space, not at its top.
  const band = Math.min(72, (p.bottom - p.top + 4) / rows.length), top = p.top - 4 + (p.bottom - p.top + 4 - band * rows.length) / 2, largest = Math.max(...rows.map((q) => q.v)), write = labelWriter(rows.map((q) => q.v), p.f);
  const names = Math.min(Math.max(...rows.map((q) => widthOf(q.name))), (p.right - p.left) * 0.32), left = p.left + names + 12, cx = (left + p.right) / 2, room = p.right - left;
  const texts = svgEl("g", { "pointer-events": "none" }), said = new LabelLayer(texts, left, p.right + 2, top - 4, p.bottom + 4), whole = rows.reduce((n, q) => n + q.v, 0);
  rows.forEach((q, i) => {
    const w = Math.max(2, (q.v / largest) * room), y = top + band * i + 1, h = Math.max(4, band - 3), mid = y + h / 2 + 4;
    p.svg.append(svgEl("text", { x: left - 12, y: mid, class: "chart-tick", "text-anchor": "end" }, fit(q.name, names + 1)),
      svgEl("rect", { x: cx - w / 2, y, width: w, height: h, rx: 3, class: `chart-cat chart-fill ${colorOf(s, 0)}`, "data-i": i }));
    if (p.o.labels === false) return;
    const text = p.o.label_show || p.o.label_format ? sayParts(p, partsOf(p, ["value"]), { series: s.name, category: q.name, value: q.v, percent: q.v / whole }, write) : `${write(q.v)} · ${shared(q.v / rows[0].v)}`;
    // Beside a part that is narrower than its number.
    if (widthOf(text, 11, 600) + 12 <= w) said.put(text, cx, mid, "middle", i, p.o.colors?.[s.at ?? 0] ? INSIDE : "chart-on");
    else said.put(text, cx + w / 2 + 8, mid, "start", i);
  });
  p.svg.append(texts);
  if (rows.length < all.length) p.svg.append(svgEl("text", { x: p.right, y: p.bottom + 4, class: "chart-remark", "text-anchor": "end" }, `First ${rows.length} of ${all.length}`));
  hover(listed(p, rows.map((q) => q.name)), (px, py) => {
    const i = Math.floor((py - top) / band);
    if (i < 0 || i >= rows.length || px < p.left) return null;
    const w = (rows[i].v / largest) * room;
    return { index: i, x: cx, y: top + band * i, x0: cx - w / 2, x1: cx + w / 2 };
  }, () => {}, p.bottom, (i) => [cx, top + band * (i + 0.5)], ({ index: i }) => ({ head: rows[i].name, rows: [
    { cls: colorOf(s, 0), name: s.name, value: fullText(rows[i].v, p.f, p.o.unit) },
    { cls: "", name: "Of the first", value: shared(rows[i].v / rows[0].v) },
    ...(i ? [{ cls: "", name: "Of the one before", value: shared(rows[i].v / rows[i - 1].v) }] : [])] }));
}

// ------------------------------------------------------------------ parts of a whole, in levels

interface Node { name: string; value: number; path: string[]; children: Node[]; cls: string }

/** The rows as a tree: a path that comes twice is added up, a row without a level ends there. */
function treeOf(p: Plan): Node {
  const root: Node = { name: "", value: 0, path: [], children: [], cls: "" };
  p.labels.forEach((label, i) => {
    const v = p.series[0].values[i];
    if (!finite(v) || v <= 0) return;
    let at = root;
    root.value += v;
    const path = p.data.paths?.[i]?.filter(Boolean) ?? [];
    for (const name of path.length ? path : [label || "(empty)"]) {
      let next = at.children.find((c) => c.name === name);
      if (!next) at.children.push(next = { name, value: 0, path: [...at.path, name], children: [], cls: "" });
      next.value += v;
      at = next;
    }
  });
  // Colours go by the order of the rows, so that a changed number moves a part and does not repaint it.
  const paint = (n: Node, cls: string) => { n.cls = cls; n.children.sort((a, b) => b.value - a.value); n.children.forEach((c) => paint(c, cls)); };
  root.children.forEach((c, i) => paint(c, seriesColor(i)));
  root.children.sort((a, b) => b.value - a.value);
  return root;
}
const depthOf = (n: Node): number => (n.children.length ? 1 + Math.max(...n.children.map(depthOf)) : 0);
/** The readout of a part: its value, and its share of the whole and of the part around it. */
const partTip = (p: Plan, root: Node, n: Node): Tip => {
  let around = root;
  for (const name of n.path.slice(0, -1)) around = around.children.find((c) => c.name === name)!;
  return { head: n.path.join(" › "), rows: [{ cls: n.cls, name: p.series[0].name, value: fullText(n.value, p.f, p.o.unit) }, { cls: "", name: "Of the whole", value: shared(n.value / root.value) }, ...(around !== root ? [{ cls: "", name: `Of ${around.name}`, value: shared(n.value / around.value) }] : [])] };
};
const partText = (p: Plan, root: Node, n: Node, write: (v: number) => string, usual: LabelPart[]) => sayParts(p, partsOf(p, usual), { series: p.series[0].name, category: n.name, value: n.value, percent: n.value / root.value }, write);

interface Box { x: number; y: number; w: number; h: number }
/** Areas in proportion to the values, kept as square as they go (largest first). */
function squares(values: number[], b: Box): Box[] {
  const out: Box[] = [], total = values.reduce((n, v) => n + v, 0);
  let { x, y, w, h } = b, i = 0;
  const unit = (w * h) / (total || 1);
  while (i < values.length) {
    const side = Math.max(1e-6, Math.min(w, h)), worst = (row: number[]) => { const sum = row.reduce((a, v) => a + v * unit, 0), thick = sum / side; return Math.max(...row.map((v) => { const long = (v * unit) / (thick || 1e-9); return Math.max(thick / (long || 1e-9), long / (thick || 1e-9)); })); };
    const row = [values[i]];
    while (i + row.length < values.length && worst([...row, values[i + row.length]]) <= worst(row)) row.push(values[i + row.length]);
    const thick = (row.reduce((a, v) => a + v, 0) * unit) / side;
    let at = 0;
    for (const v of row) {
      const long = (v * unit) / (thick || 1e-9);
      out.push(w >= h ? { x, y: y + at, w: thick, h: long } : { x: x + at, y, w: long, h: thick });
      at += long;
    }
    if (w >= h) { x += thick; w -= thick; } else { y += thick; h -= thick; }
    i += row.length;
  }
  return out;
}

function treemap(p: Plan): void {
  const root = treeOf(p), area: Box = { x: p.left, y: p.top - 4, w: p.right - p.left, h: p.bottom - p.top + 4 };
  if (!root.value) { say(p, "A treemap needs values above zero."); return; }
  const leaves: { n: Node; b: Box }[] = [], write = labelWriter(root.children.map((c) => c.value), p.f);
  const lay = (n: Node, b: Box, level: number) => {
    // A group with parts has its name over them, where that fits.
    const head = level > 0 && n.children.length && b.w > 40 && b.h > 40 ? 18 : 0;
    if (head) p.svg.append(svgEl("text", { x: b.x + 2, y: b.y + 13, class: "chart-end" }, fit(n.name, b.w - 4, 11, 500)));
    const inside = { x: b.x, y: b.y + head, w: b.w, h: b.h - head };
    if (!n.children.length) { leaves.push({ n, b }); return; }
    squares(n.children.map((c) => c.value), inside).forEach((s, i) => lay(n.children[i], level === 0 && n.children[i].children.length ? { x: s.x + 1, y: s.y + 1, w: Math.max(0, s.w - 2), h: Math.max(0, s.h - 2) } : s, level + 1));
  };
  lay(root, area, 0);
  leaves.forEach(({ n, b }, i) => {
    const w = Math.max(0.5, b.w - 2), h = Math.max(0.5, b.h - 2);
    p.svg.append(svgEl("rect", { x: b.x + 1, y: b.y + 1, width: w, height: h, rx: Math.min(3, w / 2, h / 2), class: `chart-cat chart-tile ${n.cls}`, "data-i": i }));
    if (p.o.labels === false) return;
    const line = (text: string, dy: number, cls: string) => { const t = fit(text, w - 12); if (t.length > 1 || t === text) p.svg.append(svgEl("text", { x: b.x + 7, y: b.y + dy, class: `chart-cat ${cls}`, "data-i": i, "pointer-events": "none" }, t)); };
    if (w < 28 || h < 18) return;
    if (p.o.label_show) { line(partText(p, root, n, write, []), 16, "chart-end"); return; }
    line(n.name, 16, "chart-end");
    if (h >= 34) { const t = p.o.label_format ? partText(p, root, n, write, ["value"]) : write(n.value); if (widthOf(t) <= w - 12) line(t, 30, "chart-tick chart-part"); }
  });
  hover(listed(p, leaves.map((l) => l.n.name)), (px, py) => {
    const i = leaves.findIndex(({ b }) => px >= b.x && px <= b.x + b.w && py >= b.y && py <= b.y + b.h), b = leaves[i]?.b;
    return b ? { index: i, x: b.x + b.w / 2, y: b.y + Math.min(b.h / 2, 24), x0: b.x + 8, x1: b.x + b.w - 8 } : null;
  }, () => {}, p.bottom, (i) => (leaves[i] ? [leaves[i].b.x + leaves[i].b.w / 2, leaves[i].b.y + leaves[i].b.h / 2] : null), ({ index }) => partTip(p, root, leaves[index].n));
}

function sunburst(p: Plan): void {
  const root = treeOf(p), top = p.top - 4, R = Math.min(p.right - p.left, p.bottom - top) / 2, cx = (p.left + p.right) / 2, cy = top + R;
  if (!root.value) { say(p, "A sunburst chart needs values above zero."); return; }
  const rings = depthOf(root), hole = R * (rings === 1 ? 0.5 : 0.26), thick = (R - hole) / rings, write = labelWriter(root.children.map((c) => c.value), p.f);
  const arcs: { n: Node; a: number; b: number; r0: number; r1: number }[] = [];
  const lay = (n: Node, a: number, b: number, ring: number) => {
    let at = a;
    for (const c of n.children) { const to = at + ((b - a) * c.value) / n.value; arcs.push({ n: c, a: at, b: to, r0: hole + ring * thick, r1: hole + (ring + 1) * thick }); lay(c, at, to, ring + 1); at = to; }
  };
  lay(root, -Math.PI / 2, Math.PI * 1.5, 0);
  const texts = svgEl("g", { "pointer-events": "none" }), said = new LabelLayer(texts, p.left, p.right, top, p.bottom);
  /** How long a line of text may be around a point of a part: level, so what counts is the chord. */
  const chord = (q: { a: number; b: number; r0: number; r1: number }, x: number, y: number): number => {
    const holds = (dx: number, dy: number) => { const d = Math.hypot(x + dx, y + dy); let t = Math.atan2(y + dy, x + dx); if (t < -Math.PI / 2) t += Math.PI * 2; return d >= q.r0 + 1 && d <= q.r1 - 1 && (q.b - q.a > Math.PI * 2 - 1e-6 || (t >= q.a && t <= q.b)); };
    let half = 0;
    while (half < 90 && [-5, 0, 5].every((dy) => holds(half + 1, dy) && holds(-half - 1, dy))) half++;
    return 2 * half - 4;
  };
  const at = (r: number, t: number) => `${n2(cx + r * Math.cos(t))} ${n2(cy + r * Math.sin(t))}`;
  arcs.forEach((q, i) => {
    const far = q.b - q.a > Math.PI ? 1 : 0, whole = q.b - q.a > Math.PI * 2 - 1e-6, ring = (r: number, way: 0 | 1) => `M${n2(cx - r)} ${n2(cy)}a${n2(r)} ${n2(r)} 0 1 ${way} ${n2(2 * r)} 0a${n2(r)} ${n2(r)} 0 1 ${way} ${n2(-2 * r)} 0Z`;
    p.svg.append(svgEl("path", { d: whole ? ring(q.r1, 1) + ring(q.r0, 0) : `M${at(q.r0, q.a)}L${at(q.r1, q.a)}A${n2(q.r1)} ${n2(q.r1)} 0 ${far} 1 ${at(q.r1, q.b)}L${at(q.r0, q.b)}A${n2(q.r0)} ${n2(q.r0)} 0 ${far} 0 ${at(q.r0, q.a)}Z`, class: `chart-cat chart-arc${q.n.path.length === 1 && rings > 1 ? " chart-arc-in" : ""} ${q.n.cls}`, "data-i": i }));
    if (p.o.labels === false) return;
    // Its name where the ring is long and wide enough for it.
    const r = (q.r0 + q.r1) / 2, mid = (q.a + q.b) / 2, x = r * Math.cos(mid), y = r * Math.sin(mid), inner = q.n.path.length === 1 && rings > 1;
    const whole0 = partText(p, root, q.n, write, ["category"]), text = fit(whole0, chord(q, x, y), 11, inner ? 600 : 500);
    if (text === whole0 || text.replace("…", "").length > 2) said.put(text, cx + x, cy + y + 4, "middle", i, inner ? "chart-end chart-end-in" : "chart-end");
  });
  p.svg.append(texts);
  const middle = (i: number): [number, number] => { const q = arcs[i], r = (q.r0 + q.r1) / 2, mid = (q.a + q.b) / 2; return [cx + r * Math.cos(mid), cy + r * Math.sin(mid)]; };
  hover(listed(p, arcs.map((q) => q.n.name)), (px, py) => {
    const d = Math.hypot(px - cx, py - cy);
    let t = Math.atan2(py - cy, px - cx);
    if (t < -Math.PI / 2) t += Math.PI * 2;
    const i = arcs.findIndex((q) => d >= q.r0 && d <= q.r1 && t >= q.a && t <= q.b);
    if (i < 0) return null;
    const [x, y] = middle(i);
    return { index: i, x, y: y - 6, x0: x, x1: x };
  }, () => {}, p.bottom, middle, ({ index }) => partTip(p, root, arcs[index].n));
}

// ------------------------------------------------------------------ radar

function radar(p: Plan): void {
  const n = p.labels.length;
  if (n < 3) { say(p, "A radar chart needs three categories or more."); return; }
  const top = p.top + 8, cx = (p.left + p.right) / 2, cy = (top + p.bottom - 12) / 2;
  const widest = Math.max(...p.labels.map((l) => widthOf(l))), R = Math.max(24, Math.min((p.bottom - 12 - top) / 2 - 6, (p.right - p.left) / 2 - Math.min(widest, 90) - 10));
  const values = p.series.flatMap((s) => s.values).filter(finite), lo = finite(p.o.min) ? p.o.min : Math.min(0, ...values), hi = finite(p.o.max) ? p.o.max : Math.max(...values);
  const ticks = niceTicks(lo, hi, Math.max(2, Math.min(5, Math.floor(R / 22)))), from = finite(p.o.min) ? p.o.min : ticks[0], to = finite(p.o.max) ? p.o.max : ticks[ticks.length - 1], texts = tickTexts(ticks, p.f);
  const turn = (i: number) => -Math.PI / 2 + (i / n) * Math.PI * 2, far = (v: number) => Math.max(0, Math.min(1, (v - from) / (to - from || 1))) * R;
  const at = (i: number, r: number): [number, number] => [cx + r * Math.cos(turn(i)), cy + r * Math.sin(turn(i))];
  const ring = (points: [number, number][]) => `M${points.map((q) => `${n2(q[0])} ${n2(q[1])}`).join("L")}Z`;
  if (p.o.grid_value !== false) for (const t of ticks) if (t > from && t <= to) p.svg.append(svgEl("path", { d: ring(p.labels.map((_, i) => at(i, far(t)))), class: "chart-ringline" }));
  const every = Math.max(1, Math.ceil((n * 13) / (2 * Math.PI * R)));
  p.labels.forEach((l, i) => {
    const [x, y] = at(i, R), c = Math.cos(turn(i)), [tx, ty] = at(i, R + 8);
    if (p.o.grid_category !== false) p.svg.append(svgEl("line", { x1: cx, y1: cy, x2: x, y2: y, class: "chart-spoke" }));
    if (i % every === 0) p.svg.append(svgEl("text", { x: tx, y: ty + 4 + Math.sin(turn(i)) * 4, class: "chart-tick", "text-anchor": Math.abs(c) < 0.15 ? "middle" : c > 0 ? "start" : "end" }, fit(l, Math.abs(c) < 0.15 ? 2 * R : Math.max(24, c > 0 ? p.right - tx : tx - p.left))));
  });
  const area = svgEl("g", {}), layer = svgEl("g", { "pointer-events": "none" }), said = new LabelLayer(layer, p.left, p.right, p.top - 8, p.bottom), write = labelWriter(values, p.f);
  p.series.forEach((s, k) => {
    const points = s.values.map((v, i) => (finite(v) ? at(i, far(v)) : null)), whole = points.every(Boolean), cls = colorOf(s, k);
    if (whole) area.append(svgEl("path", { d: ring(points as [number, number][]), class: `chart-area ${cls}` }), svgEl("path", { d: ring(points as [number, number][]), class: `chart-line ${cls}${dashOf(k)}` }));
    // An empty value opens the line.
    else points.forEach((q, i) => { const next = points[(i + 1) % n]; if (q && next) area.append(svgEl("path", { d: `M${n2(q[0])} ${n2(q[1])}L${n2(next[0])} ${n2(next[1])}`, class: `chart-line ${cls}` })); });
    points.forEach((q, i) => {
      if (!q) return;
      if (p.o.markers ?? n <= 24) area.append(pointMark(k, q[0], q[1], 3.5, { class: `chart-dot ${cls}` }));
      if (p.o.labels) said.around(sayParts(p, partsOf(p, ["value"]), { series: s.name, category: p.labels[i], value: s.values[i]!, percent: null }, write), q[0], q[1], 4, p.o.label_place, i);
    });
  });
  p.svg.append(area, layer);
  ticks.forEach((t, i) => { if (t > from && t <= to) p.svg.append(svgEl("text", { x: cx + 4, y: cy - far(t) + 13, class: "chart-tick chart-over-text" }, texts[i])); });
  const marks = svgEl("g", { "pointer-events": "none" });
  p.svg.append(marks);
  hover(p, (px, py) => {
    if (Math.hypot(px - cx, py - cy) > R + 16) return null;
    const i = Math.round((((Math.atan2(py - cy, px - cx) + Math.PI / 2) / (Math.PI * 2)) * n + n)) % n, [x, y] = at(i, R);
    return { index: i, x, y: y - 4, x0: x - 6, x1: x + 6 };
  }, (spot) => { marks.replaceChildren(...(spot ? p.series.flatMap((s, k) => { const v = s.values[spot.index]; if (!finite(v)) return []; const [x, y] = at(spot.index, far(v)); return [svgEl("circle", { cx: x, cy: y, r: 4.5, class: `chart-mark ${colorOf(s, k)}` })]; }) : [])); }, p.bottom, (i) => at(i, R / 2));
}

// ------------------------------------------------------------------ stock

/** Which series is which: by their names when these say so, else in the usual order. */
function stockParts(p: Plan): { open?: number; high: number; low: number; close: number } | null {
  const named = (word: RegExp) => { const k = p.series.findIndex((s) => word.test(s.name)); return k < 0 ? undefined : k; };
  const open = named(/\bopen/i), high = named(/\bhigh/i), low = named(/\blow/i), close = named(/\bclos/i);
  if (high !== undefined && low !== undefined && close !== undefined) return { open, high, low, close };
  return p.series.length >= 4 ? { open: 0, high: 1, low: 2, close: 3 } : p.series.length === 3 ? { high: 0, low: 1, close: 2 } : null;
}

function stock(p: Plan): void {
  const at = stockParts(p);
  if (!at) { say(p, "A stock chart needs 3 or 4 number columns: high, low, close, or open, high, low, close."); return; }
  const of = (part: "open" | "high" | "low" | "close", i: number) => (at[part] === undefined ? null : p.series[at[part]!].values[i]);
  const used = [at.open, at.high, at.low, at.close].filter((k): k is number => k !== undefined);
  const f = field(p, used.flatMap((k) => p.series[k].values).filter(finite)), wide = Math.max(2, Math.min(f.band * 0.62, 18)), tops = p.labels.map(() => f.bottom);
  p.labels.forEach((_, i) => {
    const o = of("open", i), h = of("high", i), l = of("low", i), c = of("close", i), x = Math.round(f.x(i)) + 0.5;
    if (!finite(h) || !finite(l)) return;
    const g = svgEl("g", { class: "chart-cat", "data-i": i });
    tops[i] = f.y(h);
    if (finite(o) && finite(c)) {
      const up = c >= o, cls = up ? UP : DOWN, a = f.y(Math.max(o, c)), b = f.y(Math.min(o, c));
      g.append(svgEl("path", { d: `M${x} ${n2(f.y(h))}V${n2(a)}M${x} ${n2(b)}V${n2(f.y(l))}`, class: `chart-stem ${cls}` }),
        svgEl("rect", { x: x - wide / 2, y: a, width: wide, height: Math.max(1.5, b - a), class: `chart-candle ${cls}${up ? " chart-hollow" : ""}` }));
    } else g.append(svgEl("path", { d: `M${x} ${n2(f.y(h))}V${n2(f.y(l))}${finite(c) ? `M${x} ${n2(f.y(c))}h${n2(Math.max(3, wide / 2))}` : ""}`, class: `chart-stem ${UP}` }));
    f.marks.append(g);
    if (p.o.labels && finite(c)) f.texts.around(sayParts(p, partsOf(p, ["value"]), { series: p.series[at.close].name, category: p.labels[i], value: c, percent: null }, labelWriter(p.series[at.close].values.filter(finite), p.f)), x, f.y(h), 2, "above", i);
  });
  follow(p, f, tops, wide / 2, (i) => {
    const o = of("open", i), c = of("close", i);
    return { head: p.labels[i] || "(empty)", rows: [...used.map((k) => { const v = p.series[k].values[i]; return { cls: "", name: p.series[k].name, value: finite(v) ? fullText(v, p.f, p.o.unit) : "–" }; }),
      ...(finite(o) && finite(c) ? [{ cls: c >= o ? UP : DOWN, name: c >= o ? "Rise" : "Fall", value: `${fullText(c - o, p.f)}${o ? ` · ${shared(Math.abs((c - o) / o))}` : ""}` }] : [])] };
  });
}

// ------------------------------------------------------------------ box and whisker

function box(p: Plan): void {
  const boxes = p.series.map((s) => p.data.boxes?.[s.at ?? 0] ?? []), single = p.o.outliers !== false, mean = p.o.mean !== false;
  const all = boxes.flat().filter((b) => b !== null), values = all.flatMap((b) => [b.low, b.high, b.q1, b.q3, ...(single ? b.far : []), ...(mean ? [b.mean] : [])]);
  if (!values.length) { say(p, "Nothing to chart."); return; }
  const f = field(p, values), k0 = p.series.length, wide = Math.min(f.band * 0.7, 48 * k0), each = wide / k0, tops = p.labels.map(() => f.bottom);
  const write = labelWriter(all.map((b) => b.median), p.f);
  p.labels.forEach((_, i) => p.series.forEach((s, k) => {
    const b = boxes[k][i];
    if (!b) return;
    const w = Math.max(3, each - (k0 > 1 ? 4 : 0)), x0 = f.x(i) - wide / 2 + each * k + (each - w) / 2, x = x0 + w / 2, cls = colorOf(s, k), cap = w / 4, y = f.y;
    const g = svgEl("g", { class: "chart-cat", "data-i": i });
    g.append(svgEl("path", { d: `M${n2(x)} ${n2(y(b.high))}V${n2(y(b.q3))}M${n2(x)} ${n2(y(b.q1))}V${n2(y(b.low))}M${n2(x - cap)} ${n2(y(b.high))}h${n2(2 * cap)}M${n2(x - cap)} ${n2(y(b.low))}h${n2(2 * cap)}`, class: `chart-stem ${cls}` }),
      svgEl("rect", { x: x0, y: y(b.q3), width: w, height: Math.max(1, y(b.q1) - y(b.q3)), rx: 2, class: `chart-tile ${cls}` }),
      svgEl("path", { d: `M${n2(x0)} ${n2(y(b.median))}h${n2(w)}`, class: "chart-median" }));
    if (mean) g.append(svgEl("path", { d: `M${n2(x - 3)} ${n2(y(b.mean) - 3)}l6 6m0 -6l-6 6`, class: "chart-mean" }));
    if (single) for (const v of b.far) g.append(pointMark(k, x, y(v), 3.5, { class: `chart-dot ${cls}` }));
    f.marks.append(g);
    tops[i] = Math.min(tops[i], y(Math.max(b.high, ...(single ? b.far : []))));
    if (p.o.labels) f.texts.put(sayParts(p, partsOf(p, ["value"]), { series: s.name, category: p.labels[i], value: b.median, percent: null }, write), x0 + w + 3, y(b.median) + 4, "start", i);
  }));
  // One box after the other, and in each the numbers that make it.
  const names = p.labels.flatMap((l) => p.series.map((s) => [l, k0 > 1 || !l ? s.name : ""].filter(Boolean).join(" · ")));
  const spot = (at: number): Spot => { const i = Math.floor(at / k0), k = at % k0, x = f.x(i) - wide / 2 + each * (k + 0.5); return { index: at, x, y: tops[i], x0: x - each / 2, x1: x + each / 2 }; };
  hover(listed(p, names), (px, py) => {
    const i = Math.floor((px - f.left) / f.band);
    if (py < f.top - 14 || py > f.bottom + 20 || px < f.left || i < 0 || i >= p.labels.length) return null;
    const k = Math.max(0, Math.min(k0 - 1, Math.floor((px - (f.x(i) - wide / 2)) / each)));
    return boxes[k][i] ? spot(i * k0 + k) : null;
  }, () => {}, f.bottom, (at) => [spot(at).x, (f.top + f.bottom) / 2], ({ index }) => {
    const k = index % k0, b = boxes[k][Math.floor(index / k0)]!, row = (name: string, v: number) => ({ cls: "", name, value: fullText(v, p.f, p.o.unit) });
    return { head: names[index], rows: [{ ...row("Median", b.median), cls: colorOf(p.series[k], k) }, row("Third quarter", b.q3), row("First quarter", b.q1), row("Whiskers to", b.high), row("and from", b.low), row("Mean", b.mean), { cls: "", name: "Values", value: `${digits(b.count, 0, 0)}${b.outside ? `, ${digits(b.outside, 0, 0)} far out` : ""}` }] };
  });
}

// ------------------------------------------------------------------ pareto

/** Columns from the largest down, and the share they make together on the right axis. */
function pareto(p: Plan): void {
  const s = p.series[0], sums = new Map<string, number>();
  p.labels.forEach((l, i) => { const v = s.values[i]; if (finite(v) && v > 0) sums.set(l || "(empty)", (sums.get(l || "(empty)") ?? 0) + v); });
  const all = [...sums].sort((a, b) => b[1] - a[1]), whole = all.reduce((n, q) => n + q[1], 0);
  if (!whole) { say(p, "A pareto chart needs values above zero."); return; }
  let run = 0;
  const shares = all.map((q) => (run += q[1]) / whole), q = listed(p, all.map((x) => x[0]));
  const f = field(q, all.map((x) => x[1]), widthOf("100%") + 8), wide = Math.min(f.band * 0.76, 64), y2 = (v: number) => f.bottom - v * (f.bottom - f.top), write = labelWriter(all.map((x) => x[1]), p.f);
  for (const t of [0, 0.25, 0.5, 0.75, 1]) p.svg.append(svgEl("text", { x: f.right + 8, y: Math.round(y2(t)) + 4, class: "chart-tick" }, `${t * 100}%`));
  all.forEach(([, v], i) => {
    const y = f.y(v);
    f.marks.append(svgEl("path", { d: barPath(f.x(i) - wide / 2, y, wide, Math.max(2, f.bottom - y), "up"), class: `chart-cat chart-fill ${colorOf(s, 0)}`, "data-i": i }));
  });
  // Numbers keep off the line of the shares: over the column, else in its top.
  if (p.o.labels ?? all.length <= 12) {
    f.texts.avoid(shares.map((v, i) => [f.x(i), y2(v)]));
    all.forEach(([name, v], i) => {
      const y = f.y(v), text = sayParts(p, partsOf(p, ["value"]), { series: s.name, category: name, value: v, percent: v / whole }, write);
      if (!f.texts.put(text, f.x(i), y - 6, "middle", i, undefined, true) && !(f.bottom - y >= 20 && f.texts.put(text, f.x(i), y + 15, "middle", i, INSIDE, true))) f.texts.put(text, f.x(i), y - 6, "middle", i);
    });
  }
  const d = `M${shares.map((v, i) => `${n2(f.x(i))} ${n2(y2(v))}`).join("L")}`, line = svgEl("g", { "pointer-events": "none" });
  line.append(svgEl("path", { d, class: "chart-halo" }), svgEl("path", { d, class: "chart-line chart-c1" }));
  if (p.o.markers ?? all.length <= 24) shares.forEach((v, i) => line.append(pointMark(1, f.x(i), y2(v), 3.5, { class: "chart-dot chart-c1" })));
  f.marks.after(line);
  follow(q, f, all.map((x, i) => Math.min(f.y(x[1]), y2(shares[i]))), wide / 2, (i) => ({ head: all[i][0], rows: [
    { cls: colorOf(s, 0), name: s.name, value: `${fullText(all[i][1], p.f, p.o.unit)} · ${shared(all[i][1] / whole)}` }, { cls: "chart-c1", name: "Running share", value: shared(shares[i]) }] }));
}

// ------------------------------------------------------------------ gauge

/** One number on an arc from the least to the most it can be, with a mark at its target. */
function gauge(p: Plan): void {
  const s = p.series[0], i = s.values.findIndex(finite), v = s.values[i];
  if (!finite(v)) { say(p, "Nothing to chart."); return; }
  const { target } = p.o, f: NumberStyle = p.f, from = p.o.min ?? Math.min(0, niceTicks(Math.min(0, v), 1, 2)[0]);
  // The arc ends a little past the value and the target.
  const reach = Math.max(v, target ?? v, from + 1e-9), nice = f.percent && reach <= 1 ? 1 : niceTicks(from, from + (reach - from) * 1.15, 4).pop()!;
  const to = Math.max(from + 1e-9, p.o.max ?? nice), top = p.top, height = p.bottom - top - 22, air = target === undefined ? 0 : 16, R = Math.max(30, Math.min((p.right - p.left) / 2 - 8 - 2.5 * air, height - air)), cx = (p.left + p.right) / 2, cy = top + Math.max(R + air, (height + R + air) / 2), thick = Math.max(10, R * 0.14), r = R - thick / 2;
  const part = (x: number) => Math.max(0, Math.min(1, (x - from) / (to - from))), at = (x: number, q: number): [number, number] => { const a = Math.PI * (1 + part(x)); return [cx + q * Math.cos(a), cy + q * Math.sin(a)]; };
  const arc = (x: number) => { const [ax, ay] = at(from, r), [bx, by] = at(x, r); return `M${n2(ax)} ${n2(ay)}A${n2(r)} ${n2(r)} 0 0 1 ${n2(bx)} ${n2(by)}`; };
  p.svg.append(svgEl("path", { d: arc(to), class: "chart-track", "stroke-width": thick }));
  if (part(v) > 0.002) p.svg.append(svgEl("path", { d: arc(v), class: `chart-cat chart-dial ${colorOf(s, 0)}`, "data-i": i, "stroke-width": thick }));
  const ends = tickTexts([from, to], f), said = p.o.label_format ? sayParts(p, ["value"], { series: "", category: "", value: v, percent: null }, () => fullText(v, f, p.o.unit)) : fullText(v, f, p.o.unit);
  p.svg.append(svgEl("text", { x: cx - r, y: cy + 16, class: "chart-tick", "text-anchor": "middle" }, ends[0]), svgEl("text", { x: cx + r, y: cy + 16, class: "chart-tick", "text-anchor": "middle" }, ends[1]));
  const size = Math.max(16, Math.min(34, R * 0.3)), value = svgEl("text", { x: cx, y: cy - (p.labels[i] ? 14 : 0), class: "chart-dial-value", "text-anchor": "middle" }, said);
  value.style.fontSize = `${Math.min(size, (size * (2 * (R - thick) - 12)) / Math.max(1, widthOf(said, size, 600)))}px`;
  p.svg.append(value);
  if (p.labels[i]) p.svg.append(svgEl("text", { x: cx, y: cy + 10, class: "chart-key", "text-anchor": "middle" }, fit(p.labels[i], 2 * (R - thick) - 12, 12)));
  if (finite(target)) {
    const [ax, ay] = at(target, R + 4), [bx, by] = at(target, R - thick - 4), [tx, ty] = at(target, R + 9), side = (tx - cx) / R;
    // The target's number stands at the end of its line.
    p.svg.append(svgEl("text", { x: tx, y: ty + 4 * Math.abs(side), class: "chart-end", "text-anchor": Math.abs(side) < 0.2 ? "middle" : side > 0 ? "start" : "end" }, fullText(target, f, p.o.unit)));
    p.svg.append(svgEl("path", { d: `M${n2(ax)} ${n2(ay)}L${n2(bx)} ${n2(by)}`, class: "chart-target" }),
      svgEl("text", { x: cx, y: Math.min(cy + 30, p.bottom + 4), class: "chart-key", "text-anchor": "middle" }, v >= target ? "Target reached" : `${fullText(target - v, f)} below the target`));
  }
  hover(listed(p, [p.labels[i]]), (px, py) => (Math.abs(Math.hypot(px - cx, py - cy) - r) <= thick && py <= cy + 4 ? { index: 0, x: at(v, r)[0], y: at(v, r)[1] - 8, x0: at(v, r)[0], x1: at(v, r)[0] } : null),
    () => {}, p.bottom, () => at(v / 2 + from / 2, r), () => ({ head: p.labels[i] || s.name, rows: [{ cls: colorOf(s, 0), name: s.name, value: fullText(v, f, p.o.unit) }, { cls: "", name: `Of ${ends[1]}`, value: shared(part(v)) }, ...(finite(target) ? [{ cls: "", name: "Target", value: fullText(target, f, p.o.unit) }] : [])] }));
}
