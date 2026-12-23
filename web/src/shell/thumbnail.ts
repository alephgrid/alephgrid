// The picture on a workbook's card: the first cells of its first sheet, drawn small in the
// grid's own colours. It is only a picture (hidden from assistive technology); the card's text
// says what the workbook holds.

import { readable } from "../contrast";
import { columnLetter, formatValue } from "../format";
import type { PreviewCell, WorkbookPreview } from "../protocol";
import { el } from "../ui";

/** Wide enough for the widest card; what does not fit is cut at its edge. */
const WIDTH = 600;
const ROWS = 7;

const shown = (c: PreviewCell) => (c.head || !c.kind ? String(c.value ?? "") : formatValue(c.value, c.kind));

function side(c: PreviewCell): string {
  if (c.style?.h === "right" || c.style?.h === "center" || c.style?.h === "left") return c.style.h;
  if (c.head) return "left";
  if (c.kind) return c.kind === "text" ? "left" : c.kind === "bool" ? "center" : "right";
  return c.align ?? "left";
}

export function thumbnail(p: WorkbookPreview): HTMLElement {
  const rows = p.rows.slice(0, ROWS);
  const columns = Math.max(1, ...rows.map((r) => r.length));
  const widths = Array.from({ length: columns }, (_, c) =>
    Math.min(104, Math.max(36, ...rows.map((r) => (r[c] ? shown(r[c]!).length * 5.2 + 12 : 0)))));
  while (widths.reduce((n, w) => n + w, 0) < WIDTH) widths.push(44);
  const base = getComputedStyle(document.documentElement).getPropertyValue("--grid-bg").trim() || "#fff";
  const cell = (c: PreviewCell | null | undefined): HTMLElement => {
    if (!c) return el("i");
    const s = c.style;
    const text = c.kind === "bool" && !c.head ? el("b", { class: c.value ? "on" : "" }) : shown(c);
    return el("i", { class: `${side(c)}${c.head ? " head" : ""}${s?.b ? " bold" : ""}`, style: {
      ...(s?.fill ? { background: s.fill } : {}),
      ...(s?.fill || s?.color ? { color: readable(s.color ?? "#111315", s.fill, base) } : {}),
    } }, text);
  };
  return el("div", { class: "thumb", style: { gridTemplateColumns: `22px ${widths.map((w) => `${Math.round(w)}px`).join(" ")}` } },
    el("i", { class: "edge" }), ...widths.map((_, c) => el("i", { class: "edge" }, columnLetter(c))),
    ...Array.from({ length: ROWS }, (_, r) => [el("i", { class: "edge" }, String(r + 1)), ...widths.map((_, c) => cell(rows[r]?.[c]))]).flat());
}
