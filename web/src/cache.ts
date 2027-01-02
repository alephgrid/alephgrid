import type { Rpc } from "./api";
import { Kept, type Was } from "./known";
import type { CellValue, Params, RowBlock, SheetCell } from "./types";
import type { CellStyle } from "./protocol";

/** Rows per block. */
export const ROW_BLOCK = 100;
/** Columns per block: only the visible column range is fetched. */
export const COL_BLOCK = 32;
const MAX_IN_FLIGHT = 4;
/** Default bound of the cache, fresh and stale blocks together. */
const DEFAULT_CACHE_BYTES = 32 << 20;
/** Keeps (row block, column block) keys exact up to 2^20 column blocks. */
const KEY_SPAN = 1 << 20;
/** Ordinary cells stop here; only a Table's records go further down. */
export const MAX_SHEET_ROWS = 1_048_576;

/** What the cache needs from the connection (an `Rpc`, or a fake in tests). */
export interface FetchRpc {
  /** `place`: names the arrangement of rows and columns in which these were read. */
  call(op: "fetch", params: Params<"fetch">): Promise<RowBlock & { place?: string }>;
  /** The latest change of the workbook that was announced. */
  revisions?: { readonly last: number };
}

/** One change of ours to a cell, from when it was made. A later one over it is checked against what it
 *  left there: `text` as typed (undefined when that says nothing, as for a paste), or against `base`,
 *  what was there before, when it was never sent. */
export interface Write {
  /** Its place among all changes of this page. */
  turn: number;
  text?: CellValue;
  base?: CellValue;
  over?: Write;
  state?: "saved" | "refused" | "unsent";
  /** It was refused for what the cell holds, and the person was told. */
  asked?: boolean;
  /** The revision it was saved as. */
  at?: number;
}
let turns = 0;
export const nextTurn = (): number => ++turns;

/**
 * Values this client wrote, by cell, shown (and used as the base of the next edit) until a
 * fetch that started after the write committed replaces them. A fetch already in flight when
 * the write was sent may still carry the old value; without this the next edit of the same
 * cell would be checked against it and refused as if someone else had changed the cell.
 */
class OwnWrites<V> {
  /** `sent`: what is on its way, oldest first. `truth`: what the server has as far as this client
   *  knows, which is not `value` while that is on its way; undefined when it cannot be told. */
  private map = new Map<string, { value: V; until: number; sent: V[]; truth: V | undefined; saved: boolean; last?: Write }>();
  /** A picture has the same map: it is copied before it changes. What it holds is replaced, never changed. */
  private lent = false;
  /** These writes as they are now (see `BlockCache.picture`). */
  picture(): OwnWrites<V> {
    this.lent = true;
    return Object.assign(new OwnWrites<V>(), this);
  }
  private get mine() {
    if (this.lent) { this.map = new Map(this.map); this.lent = false; }
    return this.map;
  }
  /** `base`: what the server had when the cell is written for the first time. */
  write(key: string, value: V, base?: V, last?: Write): void {
    // An earlier write of the cell may still be on its way: its answer is not this one's.
    const e = this.map.get(key), waits = !!e?.sent.length;
    this.mine.set(key, { value, until: Infinity, sent: [...(e?.sent ?? []), value], truth: waits ? e!.truth : base, saved: waits && e!.saved, last });
  }
  /** Cells of ours have another place now. */
  move(keys: [string, string][]): void {
    const held = keys.map(([from, to]) => [to, this.map.get(from)] as const);
    for (const [from] of keys) this.mine.delete(from);
    for (const [to, e] of held) if (e) this.mine.set(to, e);
  }
  waits(key: string): boolean { return !!this.map.get(key)?.sent.length; }
  /** The latest write of the cell, while it is on its way. */
  last(key: string): Write | undefined { const e = this.map.get(key); return e?.sent.length ? e.last : undefined; }
  /** The write that was saved in the cell and is shown as it was typed, because the cell was not read since. */
  unread(key: string, loadedAt: number | undefined): Write | undefined {
    const e = this.map.get(key);
    if (!e || e.sent.length || (loadedAt !== undefined && loadedAt >= e.until)) return undefined;
    let w = e.last;
    while (w && w.state !== "saved") w = w.over;
    return w;
  }
  /** The oldest write of each cell was answered. Blocks whose load started at `generation` or
   *  later show the ones that were saved. */
  answered(keys: string[], ok: boolean, generation: number): void {
    for (const k of keys) {
      const e = this.map.get(k);
      if (!e?.sent.length) continue;
      const [value, ...sent] = e.sent, saved = ok || e.saved, truth = ok ? value : e.truth;
      if (sent.length) this.mine.set(k, { ...e, sent, saved, truth });
      else if (saved) this.mine.set(k, { ...e, sent, saved, truth, value: truth!, until: generation });
      else this.mine.delete(k);
    }
  }
  /** Keep only what is still on its way. */
  forget(): void { for (const [k, e] of this.map) if (!e.sent.length) this.mine.delete(k); }
  clear(): void {
    this.map = new Map();
    this.lent = false;
  }
  /** The value written, unless the block (loaded at `loadedAt`) already has it. */
  get(key: string, loadedAt: number | undefined): V | undefined {
    const e = this.map.get(key);
    if (!e) return undefined;
    if (loadedAt !== undefined && loadedAt >= e.until) {
      this.mine.delete(key);
      return undefined;
    }
    return e.value;
  }
}

export const cellKey = (r: number, c: number) => `${r},${c}`;

/** Rough memory cost of some rows: strings 2 bytes per char + 16, other values 16, 16 per row. */
export function estimateBytes(rows: CellValue[][]): number {
  let n = 0;
  for (const row of rows) {
    n += 16;
    for (const v of row) n += typeof v === "string" ? 2 * v.length + 16 : 16;
  }
  return n;
}

/** Cells to have loaded: rows [r0, r1] of columns [c0, c1]. */
export interface Region { r0: number; r1: number; c0: number; c1: number }

/** The same in blocks. */
type Rect = Region;

const key = (rb: number, cb: number) => rb * KEY_SPAN + cb;
const rowBlockOf = (k: number) => Math.floor(k / KEY_SPAN);
const colBlockOf = (k: number) => k % KEY_SPAN;
const inside = (rects: Rect[], k: number): boolean => {
  const rb = rowBlockOf(k), cb = colBlockOf(k);
  return rects.some((v) => rb >= v.r0 && rb <= v.r1 && cb >= v.c0 && cb <= v.c1);
};

/** How things stood when the load of a block started. */
interface Start {
  /** The cache generation. */
  loadedAt: number;
  /** When the grid last wanted it (for least-recently-used eviction). */
  used: number;
  /** The latest change of the workbook that was announced: it is in the block, and so is all before it. */
  rev: number;
}
interface CachedBlock extends Start { bytes: number }

/**
 * Blocks of ROW_BLOCK rows by COL_BLOCK columns. Fetches only what the grid shows, plus one
 * block of margin each way and one more ahead of a steady scroll; skips blocks that scrolled
 * out of view before their turn; keeps stale blocks on screen while a refresh is in flight.
 * Memory is bounded by an estimated byte size; blocks on screen are never evicted.
 */
abstract class BlockCache<B extends CachedBlock> {
  protected blocks = new Map<number, B>();
  protected stale = new Map<number, B>();
  /** A picture has the same maps: they are copied before they change. */
  private lent = false;
  /** The latest change by somebody else for which its cells are read again. */
  theirs = 0;
  private queue: number[] = [];
  private inFlight = new Set<number>();
  protected generation = 0;
  private tick = 0;
  protected total = 0;
  /** Blocks wanted (visible plus margin), and those actually visible. */
  private wanted: Rect[] = [];
  protected visible: Rect[] = [];
  /** The first scrolled row of the last frame, and the way it moved (0 after a jump). */
  private lastRow = 0;
  private direction = 0;
  /** Columns there are (column blocks beyond them are never requested). */
  columns = 0;
  /** Rows there are, when known (row blocks beyond them are never requested). */
  rows = Infinity;
  readonly maxBytes: number;

  constructor(protected onLoaded: () => void, private onError: (e: Error) => void, options: { maxBytes?: number } = {}) {
    this.maxBytes = options.maxBytes ?? DEFAULT_CACHE_BYTES;
  }

  /** Read block `k` completely. `live` says whether its reply still counts; null drops it. */
  protected abstract read(k: number, rb: number, cb: number, start: Start, live: () => boolean): Promise<B | null>;
  /** The latest change of the workbook that was announced. */
  protected abstract get heard(): number;
  /** A block is not in the cache any more, or not shown. What was read stays known (see `Kept`). */
  protected abstract keepBlock(k: number, b: B): void;

  /** This cache as it is now: what is read or dropped later changes nothing in it. Its blocks are the same ones, so an
   *  entry of this client in a Table's row is in both. */
  picture(): this {
    let upTo = this.heard;
    for (const v of this.visible) for (let rb = v.r0; rb <= v.r1; rb++) for (let cb = v.c0; cb <= v.c1; cb++) {
      const k = key(rb, cb);
      upTo = Math.min(upTo, (this.blocks.get(k) ?? this.stale.get(k))?.rev ?? upTo);
    }
    this.lent = true;
    return Object.assign(Object.create(Object.getPrototypeOf(this)) as this, this, { upTo, readTo: this.heard });
  }
  /** Of a picture: what was on the screen had every change of the workbook up to this one. */
  upTo = 0;
  /** Of a picture: nothing in it was read after this change. */
  protected readTo = Infinity;
  /** The person goes to another sheet. */
  leave(): void { for (const [k, b] of [...this.stale, ...this.blocks].sort((x, y) => x[1].used - y[1].used)) this.keepBlock(k, b); }
  /** Whether the grid shows the cell, or others of its block; read or not. */
  shows(r: number, c: number): boolean { return this.isVisible(key(Math.floor(r / ROW_BLOCK), Math.floor(c / COL_BLOCK))); }
  private keep(): void {
    if (!this.lent) return;
    this.blocks = new Map(this.blocks);
    this.stale = new Map(this.stale);
    this.lent = false;
  }

  /** The block to show for cell (r, c): fresh, else the stale copy. */
  protected blockAt(r: number, c: number): B | undefined {
    const k = key(Math.floor(r / ROW_BLOCK), Math.floor(c / COL_BLOCK));
    return this.blocks.get(k) ?? this.stale.get(k);
  }

  /** Estimated size of everything cached, fresh and stale. */
  bytes(): number { return this.total; }

  /** Number of cached blocks, fresh and stale (for tests). */
  blockCount(): number { return this.blocks.size + this.stale.size; }

  /** Make sure rows [first, last] of columns [c0, c1] are (being) loaded. */
  ensure(first: number, last: number, c0 = 0, c1 = COL_BLOCK - 1): void {
    this.ensureAll([{ r0: first, r1: last, c0, c1 }]);
  }

  /** Make sure every region is (being) loaded: all of one frame's in one call, the scrolled
   *  one first (a second call replaces what the first one wanted). */
  ensureAll(regions: Region[]): void {
    const maxCb = this.columns > 0 ? Math.ceil(this.columns / COL_BLOCK) - 1 : Infinity;
    const maxRb = Math.ceil(this.rows / ROW_BLOCK) - 1;
    this.visible = regions.filter((r) => r.r1 >= r.r0 && r.c1 >= r.c0 && r.r0 < this.rows).map((r) => ({
      r0: Math.floor(r.r0 / ROW_BLOCK), r1: Math.min(Math.floor(r.r1 / ROW_BLOCK), maxRb),
      c0: Math.min(Math.floor(Math.max(0, r.c0) / COL_BLOCK), maxCb), c1: Math.min(Math.floor(Math.max(0, r.c1) / COL_BLOCK), maxCb),
    }));
    if (regions.length) {
      const moved = regions[0].r0 - this.lastRow;
      this.lastRow = regions[0].r0;
      if (Math.abs(moved) > ROW_BLOCK) this.direction = 0;
      else if (moved) this.direction = Math.sign(moved);
    }
    const [up, down] = this.direction > 0 ? [1, 2] : this.direction < 0 ? [2, 1] : [1, 1];
    this.wanted = this.visible.map((v) => ({ r0: Math.max(0, v.r0 - up), r1: Math.min(v.r1 + down, maxRb), c0: Math.max(0, v.c0 - 1), c1: Math.min(v.c1 + 1, maxCb) }));
    const tick = ++this.tick;
    const visibleFirst: number[] = [], margin: { k: number; far: number }[] = [];
    const seen = new Set<number>();
    for (const [i, w] of this.wanted.entries()) {
      const v = this.visible[i];
      for (let rb = w.r0; rb <= w.r1; rb++) {
        for (let cb = w.c0; cb <= w.c1; cb++) {
          const k = key(rb, cb);
          if (seen.has(k)) continue;
          seen.add(k);
          const fresh = this.blocks.get(k);
          if (fresh) { fresh.used = tick; continue; }
          const old = this.stale.get(k);
          if (old) old.used = tick;
          if (this.inFlight.has(k)) continue;
          if (this.isVisible(k)) visibleFirst.push(k);
          // Ahead of the scroll before behind it, then beside.
          else margin.push({ k, far: rb > v.r1 ? (this.direction < 0 ? 2 : rb - v.r1 - 1) : rb < v.r0 ? (this.direction < 0 ? v.r0 - rb - 1 : 2) : 3 });
        }
      }
    }
    // Visible blocks first; blocks that scrolled away before their turn are dropped.
    this.queue = [...visibleFirst, ...margin.sort((a, b) => a.far - b.far).map((m) => m.k)];
    this.pump();
  }

  /** Drop everything. */
  protected clear(): void {
    this.generation++;
    this.blocks = new Map();
    this.stale = new Map();
    this.lent = false;
    this.total = 0;
    this.queue = [];
    this.inFlight.clear();
  }

  /** Refetch on next draw but keep showing current rows meanwhile. */
  refresh(): void {
    this.generation++;
    for (const [k, b] of this.blocks) {
      this.dropFresh(k);
      this.putStale(k, b);
    }
    this.queue = [];
    this.inFlight.clear();
  }

  /** Nothing is being read or waits to be. */
  get idle(): boolean { return !this.queue.length && !this.inFlight.size; }

  /** What is on screen was read since the last refresh. */
  get current(): boolean {
    return this.visible.every((v) => { for (let rb = v.r0; rb <= v.r1; rb++) for (let cb = v.c0; cb <= v.c1; cb++) if (!this.blocks.has(key(rb, cb))) return false; return true; });
  }

  private isVisible(k: number): boolean { return inside(this.visible, k); }
  protected isWanted(k: number): boolean { return inside(this.wanted, k); }

  /** Show the part of a block that arrived; the stale copy (if any) fills the rest meanwhile. */
  protected putPart(k: number, b: B): void {
    if (this.stale.has(k)) return;
    this.keep();
    this.dropFresh(k);
    this.blocks.set(k, b);
    this.total += b.bytes;
  }

  private putFresh(k: number, b: B): void {
    this.keep();
    this.dropFresh(k);
    this.dropStale(k);
    this.blocks.set(k, b);
    this.total += b.bytes;
  }

  private putStale(k: number, b: B): void {
    this.keep();
    this.dropStale(k);
    this.stale.set(k, b);
    this.total += b.bytes;
  }

  protected dropFresh(k: number): void {
    const b = this.blocks.get(k);
    if (b) { this.keep(); this.total -= b.bytes; this.blocks.delete(k); }
  }

  private dropStale(k: number): void {
    const b = this.stale.get(k);
    if (b) { this.keep(); this.total -= b.bytes; this.stale.delete(k); }
  }

  /** Evict least recently wanted blocks, those outside the wanted region first, never visible ones. */
  private evict(): void {
    if (this.total <= this.maxBytes) return;
    const candidates: { k: number; fresh: boolean; far: boolean; used: number }[] = [];
    for (const [map, fresh] of [[this.stale, false], [this.blocks, true]] as const) {
      for (const [k, b] of map) {
        if (!this.isVisible(k)) candidates.push({ k, fresh, far: !this.isWanted(k), used: b.used });
      }
    }
    // Far before near, then stale before fresh, then oldest first.
    candidates.sort((a, b) => Number(b.far) - Number(a.far) || Number(a.fresh) - Number(b.fresh) || a.used - b.used);
    for (const c of candidates) {
      if (this.total <= this.maxBytes) break;
      this.keepBlock(c.k, (c.fresh ? this.blocks : this.stale).get(c.k)!);
      if (c.fresh) this.dropFresh(c.k);
      else this.dropStale(c.k);
    }
  }

  private pump(): void {
    while (this.inFlight.size < MAX_IN_FLIGHT && this.queue.length) {
      const k = this.queue.shift()!;
      if (!this.isWanted(k) || this.blocks.has(k) || this.inFlight.has(k)) continue;
      void this.load(k);
    }
  }

  private async load(k: number): Promise<void> {
    const gen = this.generation;
    this.inFlight.add(k);
    try {
      const block = await this.read(k, rowBlockOf(k), colBlockOf(k), { loadedAt: gen, used: this.tick, rev: this.heard }, () => gen === this.generation);
      if (gen !== this.generation || !block) return;
      this.putFresh(k, block);
      this.evict();
      this.onLoaded();
    } catch (e) {
      if (gen === this.generation) {
        this.dropFresh(k);
        this.onError(e as Error);
      }
    } finally {
      if (gen === this.generation) this.inFlight.delete(k);
      this.pump();
    }
  }
}

interface RowsBlock extends CachedBlock {
  rows: CellValue[][];
  /** Stable record id of each row. */
  ids: number[];
  /** The table generation its positions were read at (NaN when its parts disagree). */
  gen: number;
  /** See `FetchRpc`. */
  place?: string;
  part?: boolean;
}

/** Block cache for the records of a table's view, by view position and view column. */
export class RowCache extends BlockCache<RowsBlock> {
  viewId = 0;
  /** The view's current table generation (see `ViewInfo.generation`). */
  viewGeneration = 0;
  /** Record ids learned without a fetch (rows this client just appended), valid for one
   *  generation: positions name other rows once it changes. */
  private known = { generation: NaN, ids: new Map<number, number>() };
  private own = new OwnWrites<CellValue>();

  constructor(private rpc: FetchRpc, onLoaded: () => void, onError: (e: Error) => void, private options: { maxBytes?: number; kept?: KeptRows } = {}) {
    super(onLoaded, onError, options);
  }

  protected get heard(): number { return this.rpc.revisions?.last ?? 0; }
  protected keepBlock(k: number, b: RowsBlock): void { if (b.place !== undefined) this.options.kept?.put(`${b.place}:${k}`, b); }
  /** What was read last in a cell that is not loaded, when the rows lay as `place` says, with `columns` columns. */
  was(place: string, r: number, c: number, columns: number): Was | undefined {
    const rb = Math.floor(r / ROW_BLOCK), i = r % ROW_BLOCK, at = (cb: number) => this.options.kept?.get(`${place}:${key(rb, cb)}`, this.readTo);
    let record: number | undefined;
    for (let cb = 0; cb * COL_BLOCK < columns && record === undefined; cb++) record = at(cb)?.block?.ids[i];
    const got = at(Math.floor(c / COL_BLOCK)), row = got?.block?.rows[i];
    // There was no such row, or it was still to come.
    if (!got || (got.block && !row)) return record === undefined ? undefined : { record };
    return { since: got.since, value: row?.[c % COL_BLOCK], record };
  }
  override picture(): this {
    const out = super.picture();
    out.own = this.own.picture();
    return out;
  }

  /** Cached value, or undefined while loading. */
  value(r: number, c: number): CellValue | undefined {
    const block = this.blockAt(r, c);
    const own = this.own.get(cellKey(r, c), block?.loadedAt);
    if (own !== undefined) return own;
    const row = block?.rows[r % ROW_BLOCK];
    return row ? row[c % COL_BLOCK] : undefined;
  }

  /** Edits of these cells were saved (refresh first) or refused (`ok` false). */
  settled(cells: string[], ok: boolean): void {
    this.own.answered(cells, ok, this.generation);
    for (const k of cells) {
      if (this.own.waits(k)) continue;
      const was = this.replaced.get(k);
      this.replaced.delete(k);
      // Refused: what was there is shown at once, and is what the next edit starts from.
      if (!ok) was?.();
    }
  }
  /** How to put back what stood in a loaded cell before this client's unsaved value. */
  private replaced = new Map<string, () => void>();

  /** Rows `start…` of generation `generation` have these record ids (consecutive from `first`). */
  learn(start: number, first: number, count: number, generation: number): void {
    if (this.known.generation !== generation) this.known = { generation, ids: new Map() };
    for (let k = 0; k < count && k < 10_000; k++) this.known.ids.set(start + k, first + k);
  }

  /** Record id of a row from any loaded block of it (for edits by record). */
  record(r: number): number | undefined {
    if (this.known.generation === this.viewGeneration) {
      const id = this.known.ids.get(r);
      if (id !== undefined) return id;
    }
    for (const b of this.blocksOf(r)) {
      const id = b.ids[r % ROW_BLOCK];
      if (id !== undefined) return id;
    }
    return undefined;
  }

  /** Table generations of the rows [r0, r1] on screen (fresh or stale blocks). One value
   *  means the positions shown all belong to it; none, that nothing there is loaded. */
  generations(r0: number, r1: number): Set<number> {
    const out = new Set<number>();
    for (let r = r0 - (r0 % ROW_BLOCK); r <= r1; r += ROW_BLOCK) for (const b of this.blocksOf(r)) out.add(b.gen);
    return out;
  }

  /** The blocks loaded for row `r`, one per column block, fresh before stale. */
  private blocksOf(r: number): RowsBlock[] {
    const out: RowsBlock[] = [];
    for (let c = 0; c < Math.max(1, this.columns); c += COL_BLOCK) {
      const b = this.blockAt(r, c);
      if (b) out.push(b);
    }
    return out;
  }

  /** Drop everything (view changed shape). */
  reset(viewId: number, columns = 0): void {
    this.viewId = viewId;
    this.columns = columns;
    this.forgetPositions();
    this.clear();
  }

  /** The view shows the same columns in another order or selection of rows: keep the rows on
   *  screen until the new ones arrive, but nothing remembered by position. */
  rearranged(): void {
    this.forgetPositions();
    this.refresh();
  }

  private forgetPositions(): void {
    this.known = { generation: NaN, ids: new Map() };
    this.own.clear();
  }

  /** New rows of ours come after ones of somebody else: `keys` are their cells, before and now. */
  moveOwn(keys: [string, string][]): void { this.own.move(keys); }
  /** Whether an edit of the cell is still on its way, and the latest one that is. */
  pending(r: number, c: number): boolean { return this.own.waits(cellKey(r, c)); }
  last(r: number, c: number): Write | undefined { return this.own.last(cellKey(r, c)); }

  /** Optimistically show an edit before the server confirms it. */
  patch(r: number, c: number, value: CellValue, base?: CellValue, last?: Write): void {
    const key = cellKey(r, c);
    this.own.write(key, value, base, last);
    const block = this.blockAt(r, c);
    const row = block?.rows[r % ROW_BLOCK];
    if (!block || !row) return;
    const cost = (v: CellValue) => (typeof v === "string" ? 2 * v.length + 16 : 16);
    const put = (v: CellValue) => {
      const delta = cost(v) - cost(row[c % COL_BLOCK] ?? null);
      row[c % COL_BLOCK] = v;
      block.bytes += delta;
      if (this.blockAt(r, c) === block) this.total += delta;
    };
    const was = row[c % COL_BLOCK] ?? null;
    // Also in a block that is only kept by then.
    if (!this.replaced.has(key)) this.replaced.set(key, () => put(was));
    put(value);
  }

  protected async read(k: number, rb: number, cb: number, start: Start, live: () => boolean): Promise<RowsBlock | null> {
    const block: RowsBlock = { rows: [], ids: [], gen: NaN, bytes: 0, ...start };
    // A reply may stop short of the rows asked for (`truncated`): keep what came and ask for
    // the rest.
    for (;;) {
      const res = await this.rpc.call("fetch", {
        view_id: this.viewId, row_start: rb * ROW_BLOCK + block.rows.length, row_count: ROW_BLOCK - block.rows.length,
        column_start: cb * COL_BLOCK, column_count: COL_BLOCK,
      });
      if (!live()) return null;
      // Error values of spreadsheet-formula columns arrive beside the rows; show their codes.
      for (const e of res.errors ?? []) res.rows[e.row][e.column] = e.code;
      block.gen = block.rows.length === 0 || block.gen === res.generation ? res.generation : NaN;
      if (!block.rows.length || block.place !== res.place) block.place = block.rows.length ? undefined : res.place;
      const before = block.bytes;
      block.rows.push(...res.rows);
      block.ids.push(...res.ids);
      const bytes = estimateBytes(block.rows);
      // Its cost changes while it is shown in part.
      if (this.blocks.get(k) === block) this.total += bytes - before;
      block.bytes = bytes;
      block.part = !!res.truncated && !!res.rows.length && block.rows.length < ROW_BLOCK;
      if (!block.part) return block;
      if (this.blocks.get(k) !== block) this.putPart(k, block);
      this.onLoaded();
      if (!this.isWanted(k)) { this.dropFresh(k); return null; }
    }
  }
}

export type KeptRows = Kept<RowsBlock>;

interface CellsBlock extends CachedBlock {
  rows: (SheetCell | null)[][];
  /** Formats of its cells that have one (S.01), by cell key. */
  styles: Map<string, CellStyle>;
  /** Its cells that show an earlier result while a new one is calculated, by cell key. */
  waiting: Set<string>;
  /** Numbers their text does not tell exactly, by cell key. */
  numbers: Map<string, number>;
  /** The sheet layout it was read at. */
  layout: number;
}

const typed = (value: string): SheetCell | null => (value === "" ? null : [value, /^-?\d+(\.\d+)?$/.test(value) ? "right" : "left"]);

/** A formula was typed: the server says what it comes to. */
const isFormula = (value: string) => /^=./s.test(value);

/** Block cache for a sheet's ordinary cells (display values, alignment, formula text, formats). */
export class SheetCache extends BlockCache<CellsBlock> {
  /** By the id of the sheet: an entry that is still being saved is shown when its sheet is opened
   *  again, and is what the next edit of its cell starts from. */
  private owns = new Map<number, OwnWrites<string>>();
  private own = new OwnWrites<string>();
  sheet = 0;
  /** The id of the sheet. */
  private id = -1;
  private kept = new Kept<CellsBlock>();

  constructor(private rpc: Rpc, onLoaded: () => void, onError: (e: Error) => void) {
    super(onLoaded, onError);
    this.rows = MAX_SHEET_ROWS;
  }

  protected get heard(): number { return this.rpc.revisions.last; }
  protected keepBlock(k: number, b: CellsBlock): void { this.kept.put(`${this.id}:${k}`, b); }
  /** What was read last in a cell that is not loaded. */
  was(r: number, c: number): Was | undefined {
    const got = this.kept.get(`${this.id}:${key(Math.floor(r / ROW_BLOCK), Math.floor(c / COL_BLOCK))}`, this.readTo);
    const cell = got?.block?.rows[r % ROW_BLOCK]?.[c % COL_BLOCK];
    return got && { since: got.since, value: got.block && (cell ? cell[2] ?? cell[0] : "") };
  }
  override picture(): this {
    const out = super.picture();
    out.own = this.own.picture();
    return out;
  }

  /** The style of a sheet cell, if it has one and its block is loaded. */
  style(r: number, c: number): CellStyle | undefined {
    return this.blockAt(r, c)?.styles.get(cellKey(r, c));
  }

  /** Whether the cell shows an earlier result while a new one is calculated. */
  waits(r: number, c: number): boolean {
    return this.draft(r, c) !== undefined || (this.blockAt(r, c)?.waiting.has(cellKey(r, c)) ?? false);
  }

  /** The formula this client sent for a cell, until its result is read. */
  draft(r: number, c: number): string | undefined {
    const own = this.own.get(cellKey(r, c), this.blockAt(r, c)?.loadedAt);
    return own !== undefined && isFormula(own) ? own : undefined;
  }

  /** The number a cell holds, null when it holds none. */
  number(r: number, c: number): number | null {
    const cell = this.cell(r, c);
    if (!cell || cell[1] !== "right") return null;
    const n = this.blockAt(r, c)?.numbers.get(cellKey(r, c)) ?? Number(cell[0]);
    return Number.isFinite(n) ? n : null;
  }

  /** The cell, null when empty, undefined while loading. */
  cell(r: number, c: number): SheetCell | null | undefined {
    if (r >= MAX_SHEET_ROWS) return null;
    const block = this.blockAt(r, c);
    const own = this.own.get(cellKey(r, c), block?.loadedAt);
    const read = block ? block.rows[r % ROW_BLOCK]?.[c % COL_BLOCK] ?? null : undefined;
    if (own === undefined) return read;
    // A formula keeps what the cell showed before until its result is here (`waits`): its text is
    // what is edited, not what the cell says.
    return isFormula(own) ? [read?.[0] ?? "", read?.[1] ?? "left", own] : typed(own);
  }

  /** Edits of these cells of sheet `id` were saved (refresh first) or refused (`ok` false). */
  settled(id: number, cells: string[], ok: boolean): void { this.owns.get(id)?.answered(cells, ok, this.generation); }

  /** Whether an entry in the cell is still on its way, and the latest one that is. */
  pending(r: number, c: number): boolean { return this.own.waits(cellKey(r, c)); }
  last(r: number, c: number): Write | undefined { return this.own.last(cellKey(r, c)); }
  unread(r: number, c: number): Write | undefined { return this.own.unread(cellKey(r, c), this.blockAt(r, c)?.loadedAt); }
  /** What was read for the cell, whatever this client wrote since. */
  loaded(r: number, c: number): string | undefined {
    const block = this.blockAt(r, c), cell = block?.rows[r % ROW_BLOCK]?.[c % COL_BLOCK];
    return block && (cell ? cell[2] ?? cell[0] : "");
  }

  /** Layouts of the rows [r0, r1] on screen; see `RowCache.generations`. Of rows that are not on screen, the ones
   *  they were read in. */
  layoutsIn(r0: number, r1: number): Set<number> {
    const shown = new Set<number>(), out = new Set<number>();
    const [b0, b1] = [Math.floor(r0 / ROW_BLOCK), Math.floor(r1 / ROW_BLOCK)];
    for (const map of [this.stale, this.blocks]) {
      for (const [k, b] of map) if (rowBlockOf(k) >= b0 && rowBlockOf(k) <= b1) { out.add(b.layout); if (inside(this.visible, k)) shown.add(b.layout); }
    }
    return shown.size ? shown : out;
  }

  reset(id: number, sheet: number, columns: number): void {
    this.leave();
    this.id = id;
    this.sheet = sheet;
    this.columns = columns;
    for (const own of this.owns.values()) own.forget();
    this.own = this.owns.get(id) ?? new OwnWrites();
    this.owns.set(id, this.own);
    this.clear();
  }

  /** Cells a running fill is about to write: `from` says which of them have something to copy. */
  private filling: { r0: number; r1: number; c0: number; c1: number; until: number; from: (r: number, c: number) => boolean } | null = null;

  /** A fill of this range is on its way (null: it was refused). */
  expect(range: { r0: number; r1: number; c0: number; c1: number; from: (r: number, c: number) => boolean } | null): void {
    this.filling = range && { ...range, until: Infinity };
  }

  /** The fill is saved: what is read from now on has it. */
  filled(): void {
    if (this.filling) this.filling.until = this.generation;
  }

  /** Whether a fill will put something in this cell, and it is not read yet. */
  expects(r: number, c: number): boolean {
    const f = this.filling;
    if (!f || r < f.r0 || r > f.r1 || c < f.c0 || c > f.c1 || (this.blockAt(r, c)?.loadedAt ?? -1) >= f.until) return false;
    return f.from(r, c);
  }

  /** Show an edit before the server confirms it. `base`: what the cell had. */
  patch(r: number, c: number, value: string, base?: string, last?: Write): void { this.own.write(cellKey(r, c), value, base, last); }

  protected async read(_k: number, rb: number, cb: number, start: Start, live: () => boolean): Promise<CellsBlock | null> {
    const res = await this.rpc.call("sheet_fetch", {
      sheet: this.sheet, row_start: rb * ROW_BLOCK, row_count: ROW_BLOCK, column_start: cb * COL_BLOCK, column_count: COL_BLOCK,
    });
    if (!live()) return null;
    const styles = new Map((res.styles ?? []).map((s) => [cellKey(s.row, s.column), s.style]));
    let bytes = 64 + styles.size * 120;
    for (const row of res.rows) for (const cell of row) if (cell) bytes += 48 + 2 * (cell[0].length + (cell[2]?.length ?? 0));
    const waiting = new Set((res.stale ?? []).map(([r, c]) => cellKey(r, c)));
    const numbers = new Map((res.numbers ?? []).map(([r, c, n]) => [cellKey(r, c), n]));
    return { rows: res.rows, styles, waiting, numbers, layout: res.layout, bytes, ...start };
  }
}
