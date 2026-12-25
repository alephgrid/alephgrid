// Sparklines: small drawings of a row or column of numbers in one cell, and the dialog that
// makes them.
import type { Rpc } from "./api";
import type { CellArea, DrawnSparkline, SparkKind } from "./protocol";
import { formDialog, refusal, wrong } from "./ui";
import { areaText } from "./shell/rulespanel";

/** Draw one inside a cell's box. Direction, not colour, tells wins from losses. */
export function drawSparkline(ctx: CanvasRenderingContext2D, s: { kind: SparkKind; values: (number | null)[] }, box: { x: number; y: number; w: number; h: number }, ink: string, down: string): void {
  const n = s.values.length, known = s.values.filter((v): v is number => v !== null);
  const x = box.x + 6, y = box.y + 4, w = box.w - 12, h = box.h - 8;
  if (!known.length || w < 8 || h < 4) return;
  ctx.save();
  if (s.kind === "line") {
    const low = Math.min(...known), span = Math.max(...known) - low;
    const at = (i: number, v: number): [number, number] => [x + (n === 1 ? w / 2 : (i / (n - 1)) * w), span ? y + h - ((v - low) / span) * h : y + h / 2];
    ctx.strokeStyle = ctx.fillStyle = ink; ctx.lineWidth = 1.5; ctx.lineJoin = "round";
    ctx.beginPath();
    let open = false, last: [number, number] | null = null;
    s.values.forEach((v, i) => {
      if (v === null) { open = false; return; }
      last = at(i, v);
      if (open) ctx.lineTo(...last); else ctx.moveTo(...last);
      open = true;
    });
    ctx.stroke();
    // The last value, where the eye goes first.
    if (last) { ctx.beginPath(); ctx.arc(last[0], last[1], 2, 0, Math.PI * 2); ctx.fill(); }
  } else {
    const step = w / n, wide = Math.max(1, step - (step > 4 ? 2 : step > 2 ? 1 : 0));
    const high = Math.max(0, ...known), low = Math.min(0, ...known), span = high - low || 1;
    const zero = s.kind === "win_loss" ? y + h / 2 : y + (high / span) * h;
    s.values.forEach((v, i) => {
      if (!v) return;
      const tall = s.kind === "win_loss" ? h / 2 - 1 : Math.max(1, (Math.abs(v) / span) * h);
      ctx.fillStyle = v > 0 ? ink : down;
      ctx.fillRect(x + i * step, v > 0 ? zero - tall : zero, wide, tall);
    });
  }
  ctx.restore();
}

/** The sparklines of the open sheet, by cell. */
export class Sparklines {
  private at = new Map<string, DrawnSparkline>();
  private seq = 0;
  get(r: number, c: number): DrawnSparkline | undefined { return this.at.get(`${r}:${c}`); }
  /** Whether some were put there by hand; one of a formula goes when the formula does. */
  within(a: CellArea): boolean { return [...this.at.values()].some((s) => !s.formula && s.row >= a.row && s.row < a.row + a.rows && s.column >= a.column && s.column < a.column + a.columns); }
  get any(): boolean { return this.at.size > 0; }
  clear(): void { this.seq++; this.at.clear(); }
  async load(rpc: Rpc, sheet: number): Promise<boolean> {
    const mine = ++this.seq;
    const list = await rpc.call("sheet_sparklines", { sheet });
    if (mine !== this.seq) return false;
    this.at = new Map(list.map((s) => [`${s.row}:${s.column}`, s]));
    return true;
  }
}

type Holds = (r: number, c: number) => "empty" | "text" | "number";

/** Empty cells are where the sparklines go: the nearest numbers to their left are drawn. */
function leftOf(a: CellArea, holds: Holds): CellArea | null {
  if (a.columns !== 1 || a.rows > 200) return null;
  const rows = Array.from({ length: a.rows }, (_, i) => a.row + i);
  if (!rows.every((r) => holds(r, a.column) === "empty")) return null;
  const numbers = (c: number) => c >= 0 && rows.some((r) => holds(r, c) === "number");
  let end = a.column - 1;
  while (end >= 0 && end > a.column - 20 && !numbers(end)) end--;
  if (!numbers(end)) return null;
  let start = end;
  while (numbers(start - 1)) start--;
  return { row: a.row, column: start, rows: a.rows, columns: end - start + 1 };
}

/** Where to draw what is selected: right of rows of numbers, below one column. */
export function suggest(a: CellArea): CellArea {
  return a.columns === 1 && a.rows > 1 ? { row: a.row + a.rows, column: a.column, rows: 1, columns: 1 } : { row: a.row, column: a.column + a.columns, rows: a.rows, columns: 1 };
}

export async function sparklineDialog(rpc: Rpc, sheet: number, selected: CellArea, old: DrawnSparkline | undefined, read: (text: string) => CellArea | null, pick: (label: string) => (now: string) => Promise<string | null>, holds: Holds): Promise<boolean> {
  const left = old ? null : leftOf(selected, holds);
  const into = old ? { row: old.row, column: old.column, rows: 1, columns: 1 } : left ? selected : suggest(selected);
  const v = await formDialog(old ? "Change sparkline" : "Insert sparklines", [
    { name: "kind", label: "Type", type: "select", value: old?.kind ?? "line", options: [{ value: "line", label: "Line" }, { value: "bars", label: "Bars" }, { value: "win_loss", label: "Wins and losses" }] },
    { name: "data", label: "Data range", value: areaText(old?.data ?? left ?? selected), hint: "Each row gets a sparkline of its own.", pick: pick("Data range") },
    { name: "into", label: "Place result in", value: areaText(into), pick: pick("Place result in") },
  ], old ? "Save" : "Insert", (x) => {
    const data = read(x.data), at = read(x.into);
    if (!data || !at) return wrong(data ? "into" : "data", "Enter cells of this sheet, as in B2:E9.");
    return refusal(() => rpc.call("sheet_sparklines_set", { sheet, into: at, data, kind: x.kind as SparkKind }));
  }, { parts: [], ...(old ? { other: { label: "Delete", run: () => refusal(() => rpc.call("sheet_sparklines_set", { sheet, into })) } } : {}) });
  return !!v;
}
