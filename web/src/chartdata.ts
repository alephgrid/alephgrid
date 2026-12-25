// What a chart reads: cells of a sheet, groups of a Table, or single records of a Table; and how
// the values read become the chart's data, by kind.

import type { Rpc as ApiClient } from "./api";
import { type BoxShape, boxOf } from "./chartmath";
import type { ChartData, ChartOptions } from "./charts";
import type { BoxGroup, Buckets, CellArea, CellValue, ChartSource, SheetChart } from "./protocol";

type Num = number | null;
export interface ChartValues { text: string[][]; numbers: Num[][];
  /** A histogram of a Table's column: the server counted it (null: it holds no numbers). */
  buckets?: Buckets | null;
  /** A box chart of a Table's column: the server worked the boxes out. */
  boxes?: BoxGroup[];
  /** The groups of each row, when a Table is grouped by several columns. */
  paths?: string[][];
  /** What custom error bars read. */
  errorCells?: ChartData["errorCells"];
  /** Said on the chart: that it is a sample, for example. */
  note?: string }

/** A chart as this page draws it. Its options may hold what an older server does not keep: the
 *  controls for those are shown only once the server took them (`keeps`). */
export type PlacedChart = Omit<SheetChart, "options"> & { options?: ChartOptions };

/** Kinds that read a Table record by record when they have no measures. */
const RECORD_KINDS = ["histogram", "box", "scatter", "bubble"];
export const readsRecords = (c: Pick<PlacedChart, "source" | "kind">): boolean => !!c.source && !c.source.measures.length && RECORD_KINDS.includes(c.kind);

/** Two charts with the same key read the same values. */
export function readKey(c: PlacedChart): string {
  const o = c.options, custom = (o?.errors ?? []).filter((e) => e.kind === "custom").map((e) => [e.series, e.plus, e.minus]);
  const from = !c.source ? [c.data, c.data_sheet] : !readsRecords(c) ? [c.source] : [c.kind, c.source, ...(c.kind === "histogram" ? [o?.bins, o?.bin_size] : [])];
  return JSON.stringify(custom.length ? [from, custom] : from);
}

type Rpc = Pick<ApiClient, "call">;

/** Read the values of a chart that stands on the sheet at `sheet`. */
export async function readChart(rpc: Rpc, c: Pick<PlacedChart, "data" | "source" | "kind" | "options" | "data_sheet">, sheet: number | undefined): Promise<ChartValues> {
  if (sheet === undefined) return { text: [], numbers: [] };
  const errors = (c.options?.errors ?? []).filter((e) => e.kind === "custom");
  const amounts = async (area?: CellArea): Promise<Num[] | undefined> => area && (c.data_sheet === undefined ? await rpc.call("sheet_numbers", { sheet, area }) : (await rpc.call("chart_cells", { sheet_id: c.data_sheet, area })).numbers).flat();
  const [values, ...cells] = await Promise.all([
    c.source ? readsRecords(c) ? recordValues(rpc, c.kind, c.source, c.options) : groupedValues(rpc, c.source)
      : c.data_sheet === undefined ? cellValues(rpc, c.data, sheet) : rpc.call("chart_cells", { sheet_id: c.data_sheet, area: c.data }),
    ...errors.map(async (e) => ({ series: e.series, plus: await amounts(e.plus), minus: await amounts(e.minus) })),
  ]);
  return cells.length ? { ...values, errorCells: cells } : values;
}

/** Cells: labels as shown; values as computed, so number formats ($1,234.50, 12%) do not hide them. */
export async function cellValues(rpc: Rpc, a: CellArea, sheet: number): Promise<ChartValues> {
  const [block, numbers] = await Promise.all([
    rpc.call("sheet_fetch", { sheet, row_start: a.row, row_count: a.rows, column_count: a.column + a.columns }),
    rpc.call("sheet_numbers", { sheet, area: a }),
  ]);
  return { text: Array.from({ length: a.rows }, (_, i) => Array.from({ length: a.columns }, (_, j) => block.rows[i]?.[a.column + j]?.[0] ?? "")), numbers };
}

const whole = (n: number) => n.toLocaleString("en-US");

/** Single records of a Table, counted or sampled by the server, however many there are. */
export async function recordValues(rpc: Rpc, kind: string, s: ChartSource, o: ChartOptions = {}): Promise<ChartValues> {
  const { table, groups, filters } = s;
  if (kind === "histogram") return { text: [], numbers: [], buckets: await rpc.call("table_buckets", { table, column: groups[0], filters, ...(o.bins !== undefined ? { bins: o.bins } : {}), ...(o.bin_size !== undefined ? { bin_size: o.bin_size } : {}) }) };
  if (kind === "box") {
    const boxes = await rpc.call("table_boxes", { table, column: groups[groups.length - 1], filters, ...(groups.length > 1 ? { by: groups[0] } : {}) });
    const most = Math.max(0, ...boxes.map((b) => b.far.length));
    return { text: [], numbers: [], boxes, ...(boxes.some((b) => b.outside > b.far.length) ? { note: `Of the far values, the ${most} furthest of each box are drawn` } : {}) };
  }
  const { points, total } = await rpc.call("table_points", { table, columns: groups, filters });
  return { text: [groups, ...points.map((p) => p.map(String))], numbers: [groups.map(() => null), ...points],
    ...(total > points.length ? { note: `A sample of ${whole(points.length)} of ${whole(total)} records` } : {}) };
}

/** The groups and measures of a chart's Table, as its text and numbers. */
export async function groupedValues(rpc: Rpc, s: ChartSource): Promise<ChartValues> {
  const { result } = await rpc.call("analyze", { spec: { kind: "report", table: s.table, groups: s.groups, measures: s.measures, calculated: [], totals: false, filters: s.filters } });
  if (result.truncated) throw new Error("That makes more groups than a chart shows (500). Group by a column with fewer different values.");
  const first = s.groups.length, label = (v: CellValue) => (v === null || v === "" ? "(empty)" : String(v));
  const text = [[s.groups.join(" and "), ...s.measures.map((m) => m.name)], ...result.rows.map((r) => [r.slice(0, first).map(label).join(" · "), ...s.measures.map((_, i) => label(r[first + i]))])];
  const number = (v: CellValue) => (typeof v === "number" ? v : typeof v === "string" && v !== "" && Number.isFinite(Number(v)) ? Number(v) : null);
  return { text, paths: result.rows.map((r) => r.slice(0, first).map(label)),
    numbers: [Array.from({ length: s.measures.length + 1 }, () => null), ...result.rows.map((r) => [first === 1 ? number(r[0]) : null, ...s.measures.map((_, i) => number(r[first + i]))])] };
}

/** The columns of a Table a chart of records reads, when it turns from one kind into another. A
 *  text says why it cannot. `numeric` are the Table's columns of numbers. */
export function turnColumns(groups: string[], from: string, to: string, numeric: string[]): string[] | string {
  const single = (kind: string) => kind === "histogram" || kind === "box", up = single(from) ? groups[groups.length - 1] : groups[1];
  if (single(to)) return [up];
  const have = single(from) ? [up] : groups, need = to === "bubble" ? 3 : 2, more = numeric.filter((c) => !have.includes(c));
  if (have.length + more.length < need) return `This type needs ${need} columns of numbers`;
  // The one that was counted goes up; another one goes across.
  if (single(from)) return [more[0], up, ...more.slice(1)].slice(0, need);
  return [...have, ...more].slice(0, need);
}

// ------------------------------------------------------------------ by kind

/** Rows of cells down to the last filled one, without the heading. */
function filled(v: ChartValues): { head: string[]; rows: string[][]; numbers: Num[][] } {
  const rows = v.text.slice(1);
  let end = rows.length;
  while (end && rows[end - 1].every((t) => !t)) end--;
  return { head: v.text[0] ?? [], rows: rows.slice(0, end), numbers: v.numbers.slice(1, end + 1) };
}

/** How many of the first columns are levels: the chosen number, else those without numbers. */
export function levelsOf(v: ChartValues, columns: number, chosen?: number): number {
  if (chosen) return Math.min(chosen, Math.max(1, columns - 1));
  const { rows, numbers } = filled(v), words = (j: number) => rows.some((r) => r[j]) && rows.filter((_, i) => numbers[i]?.[j] != null).length * 2 < rows.filter((r) => r[j]).length;
  let n = 0;
  while (n < Math.min(6, columns - 1) && words(n)) n++;
  return Math.max(1, n);
}

/** Cells with levels in their first columns and values after them. An empty level is the one
 *  above it, as in a list that names each group once. */
export function levelData(v: ChartValues, columns: number, o: ChartOptions, base: ChartData): ChartData {
  if (v.paths) return { ...base, paths: v.paths };
  const n = levelsOf(v, columns, o.levels), { head, rows } = filled(v), above: string[] = [];
  const paths = rows.map((r) => {
    let same = true;
    return Array.from({ length: n }, (_, j) => {
      if (r[j]) { if (r[j] !== above[j]) above.length = j; same = false; above[j] = r[j]; return r[j]; }
      return same && r.slice(j + 1, n).some(Boolean) ? above[j] ?? "" : "";
    }).filter(Boolean);
  });
  const series = base.series.slice(n - 1).map((s, k) => ({ ...s, name: o.names?.[k] || s.name }));
  return { ...base, series, paths, labels: paths.map((p) => p[p.length - 1] ?? ""), title: `${series[0]?.name ?? "Values"} by ${head.slice(0, n).filter(Boolean).join(" and ").toLowerCase() || "category"}` };
}

/** Rows of values as boxes: one for each category that comes more than once, else one for each
 *  series over all of its rows. */
export function boxData(base: ChartData): ChartData {
  const names = [...new Set(base.labels)], grouped = names.length < base.labels.length && names.some((n) => n);
  const labels = grouped ? names : [""];
  const boxes: (BoxShape | null)[][] = base.series.map((s) => labels.map((l) => boxOf(s.values.filter((v, i): v is number => v !== null && (!grouped || base.labels[i] === l)))));
  return { ...base, labels, boxes, series: base.series.map((s, k) => ({ ...s, values: boxes[k].map((b) => b?.median ?? null) })), ...(grouped ? {} : { title: base.title?.replace(/ by [^,]*$/, "") }) };
}

/** Columns as bubbles: across, up and size, then further pairs of up and size. A first column of
 *  words names the bubbles. */
export function bubbleData(base: ChartData): ChartData {
  const named = base.labels.some((l) => l) && !(base.x ?? []).some((v) => v !== null), all = [...base.series];
  const x = named ? all[0]?.values : base.x, xName = named ? all[0]?.name : base.xName, rest = named ? all.slice(1) : all;
  const series: ChartData["series"] = [];
  for (let k = 0; k < rest.length; k += 2) series.push({ ...rest[k], ...(rest[k + 1] ? { sizes: rest[k + 1].values, sizeName: rest[k + 1].name } : {}) });
  return { ...base, series, x, xName, title: `${series.map((s) => s.name).join(" and ")}${xName ? ` by ${xName.toLowerCase()}` : ""}` };
}
