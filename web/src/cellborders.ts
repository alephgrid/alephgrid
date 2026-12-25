// The lines around a cell, in the grid and in the previews of the dialog.

import type { CellLine } from "./protocol";

/** The line styles to choose from; files may bring others, which are drawn as the nearest. */
export const LINE_STYLES: { value: string; label: string }[] = [
  { value: "thin", label: "Thin" }, { value: "medium", label: "Medium" }, { value: "thick", label: "Thick" },
  { value: "dashed", label: "Dashed" }, { value: "dotted", label: "Dotted" }, { value: "double", label: "Double" },
];

const DASHES: Record<string, number[]> = {
  dashed: [5, 3], dotted: [2, 2], hair: [1, 1], dashdot: [6, 2, 2, 2], dashdotdot: [6, 2, 2, 2, 2, 2],
  mediumdashed: [7, 4], mediumdashdot: [8, 3, 3, 3], mediumdashdotdot: [8, 3, 3, 3, 3, 3], slantdashdot: [8, 3, 3, 3],
};

/** Draw one side: `at` is the pixel of the shared edge, from `from` to `to` along it. */
export function drawLine(ctx: CanvasRenderingContext2D, line: CellLine, across: boolean, at: number, from: number, to: number, color: string, back: string): void {
  const rect = (offset: number, thick: number, ink: string) => {
    ctx.fillStyle = ink;
    if (across) ctx.fillRect(from, at + offset, to - from, thick); else ctx.fillRect(at + offset, from, thick, to - from);
  };
  const dash = DASHES[line.style];
  if (line.style === "double") { rect(0, 1, back); rect(-1, 1, color); rect(1, 1, color); return; }
  if (!dash) { rect(line.style === "thin" ? 0 : -1, line.style === "thick" ? 3 : line.style === "medium" ? 2 : 1, color); return; }
  const wide = line.style.startsWith("medium") || line.style === "slantdashdot" ? 2 : 1, middle = at + (wide === 2 ? 0 : 0.5);
  // The gaps show the cell, not the grid line under them.
  rect(wide === 2 ? -1 : 0, wide, back);
  ctx.save();
  ctx.strokeStyle = color; ctx.lineWidth = wide; ctx.setLineDash(dash);
  ctx.beginPath();
  if (across) { ctx.moveTo(from, middle); ctx.lineTo(to, middle); } else { ctx.moveTo(middle, from); ctx.lineTo(middle, to); }
  ctx.stroke();
  ctx.restore();
}
