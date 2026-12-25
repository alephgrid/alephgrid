// One printed page as elements: real text in boxes at the places the grid gives them, so it is
// sharp at any size and can be selected in a saved PDF.

import { drawShape } from "../sheetshapes";
import type { Rpc } from "../api";
import { paintChart, type ChartType } from "../charts";
import { columnLetter } from "../format";
import { drawLine } from "../cellborders";
import { drawShaped, fontStack, isShaped, scriptShift, scriptSize, textPad } from "../celltext";
import { BAR_ALPHA, cellFont, fitNumber, fitText, fontSize, ROW_H } from "../grid";
import type { CellStyle, PageSetup } from "../protocol";
import { drawn } from "../sheetcharts";
import { drawSparkline } from "../sparklines";
import { el } from "../ui";
import { fillTokens, MM, paperSize, type Band, type Plan, type TokenValues } from "./pages";
import { drawing, gridFamily, measuring } from "./pen";
import { TEXT, type CellLook, type PrintSheet } from "./sheet";

const ACCENT = "#036C4E", DANGER = "#C2362B";
const px = (n: number) => `${Math.round(n * 100) / 100}px`;

/** The pictures of a workbook, each read once, as addresses of this page. */
export class PictureFiles {
  private files = new Map<string, Promise<string>>();
  constructor(private rpc: Rpc) {}
  get(id: string): Promise<string> {
    let f = this.files.get(id);
    if (!f) {
      f = this.rpc.call("image_data", { file: id }).then((d) => URL.createObjectURL(new Blob([Uint8Array.from(atob(d.data), (c) => c.charCodeAt(0))], { type: `image/${d.kind}` })));
      f.catch(() => this.files.delete(id));
      this.files.set(id, f);
    }
    return f;
  }
  dispose(): void { for (const f of this.files.values()) f.then((url) => URL.revokeObjectURL(url), () => {}); this.files.clear(); }
}

function check(on: boolean): SVGSVGElement {
  const t = document.createElement("template");
  t.innerHTML = `<svg width="14" height="14" viewBox="0 0 14 14" fill="none">${on ? '<rect width="14" height="14" rx="3.5" fill="#047857"/><path d="M3.75 7.25 6 9.5l4.25-4.75" stroke="#fff" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>' : '<rect x=".75" y=".75" width="12.5" height="12.5" rx="3" stroke="#61676E" stroke-width="1.5"/>'}</svg>`;
  return t.content.firstElementChild as SVGSVGElement;
}

const box = (cls: string, x: number, y: number, w: number, h: number, ...inside: (Node | string)[]): HTMLElement =>
  el("div", { class: cls, style: `left:${px(x)};top:${px(y)};width:${px(w)};height:${px(h)}` }, ...inside);

/** The text of a cell in a box `w` wide; `room` is the width it may take, over empty cells too. */
function textBox(look: CellLook, x: number, y: number, w: number, h: number, room = w): HTMLElement {
  const { st, cell } = look, head = cell?.kind === "header", pad = textPad(st);
  if (cell?.kind === "check") return box("print-text at-center", x, y, w, h, check(!!cell.on));
  if (cell?.chips?.length) return box("print-text print-chips", x, y, w, h, ...cell.chips.map((c) => el("span", { class: "print-chip", style: `background:${c.fill};color:${c.ink}` }, c.text)));
  const font = cellFont(st, gridFamily(), h);
  if (st && cell && isShaped(st)) {
    const whole = cell.align !== "right" || st.shrink || st.rotation || st.h === "fill";
    const text = whole ? look.text : fitNumber(measuring(font), look.text, w - pad - 2, !cell.exact && !st.num_fmt);
    return box(st.rotation ? "print-drawn print-turned" : "print-drawn", x, y, w, h, drawing(w, h, (ctx) => {
      ctx.font = font; ctx.fillStyle = look.ink;
      drawShaped(ctx, text, st, { x: 0, y: 0, w, h, align: cell.align, size: scriptSize(st, fontSize(st, h)) });
    }));
  }
  const across = st?.h === "centercontinuous", align = across ? "center" : look.align;
  const out = box(`print-text at-${align}`, x, y, room, h), s = out.style;
  if (look.ink !== TEXT) s.color = look.ink;
  if (head) s.fontWeight = "600";
  if (st) {
    const size = scriptSize(st, fontSize(st, h));
    if (size !== 13) s.fontSize = `${size}px`;
    if (st.b) s.fontWeight = "600";
    if (st.i) s.fontStyle = "italic";
    if (st.font) s.fontFamily = fontStack(st.font, gridFamily());
    if (st.u || st.s) s.textDecoration = [st.u && "underline", st.s && "line-through", st.uu && "double"].filter(Boolean).join(" ");
    if (st.v === "top") s.alignItems = "flex-start";
    if (pad !== 8) s[align === "right" ? "paddingRight" : "paddingLeft"] = `${pad}px`;
  }
  s.lineHeight = px(st?.v === "top" ? Math.min(h, Math.max(ROW_H, fontSize(st, h) * 1.4)) : h);
  const text = head ? fitText(measuring(`600 13px ${gridFamily()}`), look.text, w - 16)
    // A number cut at its column's edge would read as another number.
    : cell?.align === "right" ? fitNumber(measuring(font), look.text, w - pad - 2, !cell.exact && !st?.num_fmt) : look.text;
  const shift = scriptShift(st, fontSize(st, h));
  out.append(shift ? el("span", { style: `position:relative;top:${shift}px` }, text) : text);
  return out;
}

/** The cells of one part of a page: repeated or not, along each axis. */
function pane(sheet: PrintSheet, rows: Band, columns: Band, setup: PageSetup, files: PictureFiles, waits: Promise<unknown>[]): HTMLElement {
  const x0 = sheet.columns.at(columns.from), y0 = sheet.rows.at(rows.from);
  const X = (c: number) => sheet.columns.at(c) - x0, Y = (r: number) => sheet.rows.at(r) - y0;
  const W = X(columns.to + 1), H = Y(rows.to + 1);
  const out = box("print-pane", 0, 0, W, H);
  const lines = document.createDocumentFragment(), cells = document.createDocumentFragment(), texts = document.createDocumentFragment(), edges = document.createDocumentFragment();
  const shown: number[] = [];
  for (let c = columns.from; c <= columns.to; c++) if (sheet.width(c)) shown.push(c);
  if (setup.gridlines) {
    for (const c of shown) lines.append(box("print-line", X(c + 1) - 1, 0, 1, H));
    for (let r = rows.from; r <= rows.to; r++) if (sheet.height(r)) lines.append(box("print-line", 0, Math.min(H - 1, Y(r + 1)), W, 1));
  }
  // On the lines between the cells, as on the grid, and never off the page.
  const borders = (st: CellStyle, x: number, y: number, w: number, h: number, back: string | undefined) => {
    for (const key of ["t", "b", "l", "r"] as const) {
      if (!st.borders?.includes(key)) continue;
      const line = st.lines?.[key] ?? { style: "thin" }, across = key === "t" || key === "b", color = line.color ?? (st.lines ? TEXT : "#5F666D");
      const slack = line.style === "thin" ? 0 : 1, most = (across ? H : W) - 1 - slack;
      const at = Math.min(most, Math.max(slack, key === "t" ? y : key === "b" ? y + h : key === "l" ? x - 1 : x + w - 1));
      if (line.style === "thin") {
        const b = across ? box("print-border", x, at, w, 1) : box("print-border", at, y, 1, h);
        if (line.color || st.lines) b.style.background = color;
        edges.append(b);
      } else edges.append(across ? box("print-drawn", x, at - 2, w, 6, drawing(w, 6, (ctx) => drawLine(ctx, line, true, 2, 0, w, color, back ?? "#FFFFFF")))
        : box("print-drawn", at - 2, y, 6, h, drawing(6, h, (ctx) => drawLine(ctx, line, false, 2, 0, h, color, back ?? "#FFFFFF"))));
    }
  };
  const spilled = (r: number, c: number, look: CellLook, end: number) => {
    const x = X(c), w = sheet.width(c), room = X(end + 1) - x;
    if (setup.gridlines) {
      // The text runs over the lines between the cells it crosses.
      const reach = x + textPad(look.st) + measuring(cellFont(look.st, gridFamily(), sheet.height(r))).measureText(look.text).width;
      for (let k = c; k < end; k++) {
        const at = X(k + 1) - 1, fill = sheet.look(r, k)?.fill;
        if (at > reach) break;
        const gap = box("print-gap", at, Y(r) + 1, 1, sheet.height(r) - 1);
        if (fill) gap.style.background = fill;
        cells.append(gap);
      }
    }
    texts.append(textBox(look, x, Y(r), w, sheet.height(r), room));
  };
  for (let r = rows.from; r <= rows.to; r++) {
    const h = sheet.height(r);
    if (!h) continue;
    const y = Y(r);
    // The nearest filled cell at the left may reach into this page.
    if (columns.from > 0 && !sheet.cell(r, columns.from)?.text) {
      let c = columns.from - 1;
      while (c > 0 && !sheet.cell(r, c)?.text) c--;
      const look = sheet.look(r, c), end = look?.text ? sheet.spillEnd(r, c, columns.to) : c;
      if (look && sheet.width(c) && end >= columns.from) spilled(r, c, look, end);
    }
    for (const c of shown) {
      if (sheet.mergeAt(r, c)) continue;
      const look = sheet.look(r, c);
      if (!look) continue;
      const x = X(c), w = sheet.width(c), head = look.cell?.kind === "header";
      if (look.fill || head) {
        const b = box("print-fill", x, y, w, h);
        b.style.background = head ? (look.cell!.band ? "var(--table-head-strong)" : "var(--table-head)") : look.fill!;
        cells.append(b);
      }
      if (look.bar) {
        const room = w - 5, zero = 2 + room * look.bar.zero, end = 2 + room * look.bar.end, color = end < zero ? DANGER : "#047857";
        const b = box("print-fill", x + Math.min(zero, end), y + 3, Math.abs(end - zero), h - 6);
        Object.assign(b.style, { background: color, opacity: String(BAR_ALPHA) });
        cells.append(b);
        if (look.bar.axis) { const axis = box("print-fill", x + zero, y, 1, h); axis.style.background = "#868C93"; cells.append(axis); }
      }
      if (look.spark) cells.append(box("print-drawn", x, y, w, h, drawing(w, h, (ctx) => drawSparkline(ctx, look.spark!, { x: 0, y: 0, w, h }, ACCENT, DANGER))));
      if (look.text) {
        const end = look.st?.h === "centercontinuous" ? sheet.acrossEnd(r, c) : sheet.spillEnd(r, c, sheet.columns.band.to);
        if (end > c) spilled(r, c, look, end); else texts.append(textBox(look, x, y, w, h));
      }
      if (look.st?.borders) borders(look.st, x, y, w, h, look.fill);
    }
  }
  const meets = (x: number, y: number, w: number, h: number) => w > 0 && h > 0 && x < W && y < H && x + w > 0 && y + h > 0;
  for (const m of sheet.merges) {
    if (m.r0 > rows.to || m.r1 < rows.from || m.c0 > columns.to || m.c1 < columns.from) continue;
    const x = X(m.c0), y = Y(m.r0), w = X(m.c1 + 1) - x, h = Y(m.r1 + 1) - y, look = sheet.look(m.r0, m.c0);
    if (!meets(x, y, w, h)) continue;
    // Over the lines inside it, with the ones around it kept: they are on the next pixel below.
    const b = setup.gridlines ? box("print-fill print-merged", x, y > 0 ? y + 1 : y, w, Math.min(H, y + h + 1) - (y > 0 ? y + 1 : y)) : box("print-fill", x, y, w, h);
    b.style.background = look?.fill ?? "#FFFFFF";
    cells.append(b);
    if (look?.text) texts.append(textBox(look, x, y, w, h));
    // The border of a merged cell is on the cells at its edges.
    const sides: CellStyle = { borders: "", lines: {} };
    for (const [side, r, c] of [["t", m.r0, m.c0], ["l", m.r0, m.c0], ["b", m.r1, m.c0], ["r", m.r0, m.c1]] as const) {
      const from = [sheet.style(r, c), sheet.style(m.r0, m.c0)].find((st) => st?.borders?.includes(side));
      if (from) { sides.borders += side; sides.lines![side] = from.lines?.[side] ?? { style: "thin", color: from.lines ? TEXT : "#5F666D" }; }
    }
    if (sides.borders) borders(sides, x, y, w, h, look?.fill);
  }
  // The rule under a Table's header.
  for (const t of sheet.tables()) if (rows.from === 0 && t.c0 <= columns.to && t.c1 >= columns.from) edges.append(box("print-rule", X(Math.max(t.c0, columns.from)), Y(1) - 2, X(Math.min(t.c1, columns.to) + 1) - X(Math.max(t.c0, columns.from)), 2));
  const over = document.createDocumentFragment();
  for (const p of sheet.images) {
    const x = X(p.column) + (p.in_cell ? 2 : 0), y = Y(p.row) + (p.in_cell ? 2 : 0), w = p.in_cell ? sheet.width(p.column) - 4 : p.width, h = p.in_cell ? sheet.height(p.row) - 4 : p.height;
    if (!meets(x, y, w, h)) continue;
    const img = el("img", { alt: p.alt });
    if (p.in_cell) img.style.objectFit = "contain";
    waits.push(files.get(p.file).then((url) => { img.src = url; return img.decode(); }).catch(() => {}));
    over.append(box("print-image", x, y, w, h, img));
  }
  for (const { chart, values } of sheet.charts) {
    const x = X(chart.column), y = Y(chart.row);
    if (!meets(x, y, chart.width, chart.height)) continue;
    const body = box("print-chart", x, y, chart.width, chart.height);
    let ok = false;
    try { ok = !!values && paintChart(body, drawn(chart, values), chart.kind as ChartType, { width: chart.width, height: chart.height, pad: 16, heading: true, options: chart.options }); } catch { /* said below */ }
    if (!ok) body.replaceChildren(el("p", { class: "print-chart-note" }, "This chart has no numbers to plot."));
    over.append(body);
  }
  for (const s of sheet.shapes) {
    const x = X(s.column) + s.dx, y = Y(s.row) + s.dy, reach = Math.hypot(s.width, s.height) / 2, mx = x + s.width / 2, my = y + s.height / 2;
    if (!meets(mx - reach, my - reach, 2 * reach, 2 * reach)) continue;
    const at = box("print-shape", x, y, s.width, s.height);
    drawShape(at, s);
    over.append(at);
  }
  out.append(lines, cells, texts, edges, over);
  return out;
}

const bandsOf = (b: { from: number; to: number; lead: Band | null }): Band[] => (b.lead ? [b.lead, { from: b.from, to: b.to }] : [{ from: b.from, to: b.to }]);

/** Page `index` of a sheet's plan, at the paper's size. Pictures that still load are in `waits`. */
export function buildPage(sheet: PrintSheet, setup: PageSetup, plan: Plan, index: number, values: TokenValues, files: PictureFiles, waits: Promise<unknown>[]): HTMLElement {
  const paper = paperSize(setup), m = setup.margins, at = plan.pages[index];
  const page = el("div", { class: "print-paper", style: `width:${paper.width}mm;height:${paper.height}mm` });
  const rows = bandsOf(plan.rows[at.row]), columns = bandsOf(plan.columns[at.column]);
  const wide = (b: Band) => sheet.columns.at(b.to + 1) - sheet.columns.at(b.from), tall = (b: Band) => sheet.rows.at(b.to + 1) - sheet.rows.at(b.from);
  const head = setup.headings ? sheet.axes(setup)!.headings : { width: 0, height: 0 };
  const width = head.width + columns.reduce((n, b) => n + wide(b), 0), height = head.height + rows.reduce((n, b) => n + tall(b), 0);
  const bodyW = (paper.width - m.left - m.right) * MM, bodyH = (paper.height - m.top - m.bottom) * MM;
  const left = m.left * MM + (setup.center_across ? Math.max(0, (bodyW - width * plan.scale) / 2) : 0);
  const top = m.top * MM + (setup.center_down ? Math.max(0, (bodyH - height * plan.scale) / 2) : 0);
  const cells = el("div", { class: `print-cells${setup.gridlines ? " print-ruled" : ""}`, style: `width:${px(width)};height:${px(height)};transform:scale(${plan.scale})` });
  let y = head.height;
  for (const r of rows) {
    let x = head.width;
    for (const c of columns) {
      const p = pane(sheet, r, c, setup, files, waits);
      p.style.left = px(x); p.style.top = px(y);
      cells.append(p);
      x += wide(c);
    }
    y += tall(r);
  }
  if (setup.headings) {
    cells.append(box("print-heading", 0, 0, head.width, head.height));
    let x = head.width;
    for (const b of columns) for (let c = b.from; c <= b.to; c++) if (sheet.width(c)) { cells.append(box("print-heading", x, 0, sheet.width(c), head.height, columnLetter(c))); x += sheet.width(c); }
    let y = head.height;
    for (const b of rows) for (let r = b.from; r <= b.to; r++) if (sheet.height(r)) { cells.append(box("print-heading", 0, y, head.width, sheet.height(r) + (y + sheet.height(r) < height ? 1 : 0), String(r + 1))); y += sheet.height(r); }
  }
  // What is wider or higher than the paper leaves is cut at the margins.
  page.append(el("div", { class: "print-body", style: `left:${px(left)};top:${px(top)};width:${px(Math.min(width * plan.scale, bodyW))};height:${px(Math.min(height * plan.scale, bodyH))}` }, cells));
  for (const [what, edge, t] of [["header", m.header, setup.header], ["footer", m.footer, setup.footer]] as const) {
    if (!t.left && !t.center && !t.right) continue;
    page.append(el("div", { class: `print-margin print-${what}`, style: `left:${m.left}mm;right:${m.right}mm;${what === "header" ? "top" : "bottom"}:${edge}mm` },
      ...[t.left, t.center, t.right].map((x) => el("span", {}, fillTokens(x, values)))));
  }
  return page;
}
