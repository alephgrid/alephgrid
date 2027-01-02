// What the page knows of cells that are not read now: their sheet was just opened, or they were far away. Nothing of
// it is shown, as somebody else may have changed it since. But it tells what a person saw last in such a cell, in
// which record, and when. What they type over the cell is checked against that. So nothing is replaced that nobody
// saw, and nobody is asked about a change that no one else made (see `WorkbookScreen.guess` and `foreign`).

import type { CellArea, CellValue } from "./protocol";
import { areaContains } from "./sheetarea";

/** When a cell was known: every change up to revision `at` was in it. `layout`: how the cells of the sheet lay then
 *  (see `SheetInfo.layout`). */
export interface Since { at: number; layout?: number }
/** Nobody saw the cell. */
export const NEVER: Since = { at: -1 };
/** What was read last in a cell, as far as it is still known. */
export interface Was { since?: Since; value?: CellValue; record?: number }

/** A block of cells. `rev`: every change up to this one is in it. `part`: some of its rows were not read. */
interface Block { rev: number; bytes: number; layout?: number; part?: boolean }

/** Blocks that were read and are in no cache any more: another sheet was opened, or there was no room. */
export class Kept<B extends Block> {
  private static BYTES = 16 << 20;
  private static BLOCKS = 10_000;
  private blocks = new Map<string, { block: B; bytes: number }>();
  private bytes = 0;
  /** Of the oldest ones, which were dropped here too, when they were read. */
  private dropped = new Map<string, Since>();

  put(place: string, block: B): void {
    const had = this.blocks.get(place), { bytes } = block;
    if ((had?.block.rev ?? this.dropped.get(place)?.at ?? -1) > block.rev) return;
    this.blocks.delete(place);
    this.dropped.delete(place);
    this.blocks.set(place, { block, bytes });
    this.bytes += bytes - (had?.bytes ?? 0);
    for (const [k, old] of this.blocks) {
      if (this.bytes <= Kept.BYTES) break;
      this.blocks.delete(k);
      this.bytes -= old.bytes;
      if (!old.block.part) this.dropped.set(k, { at: old.block.rev, layout: old.block.layout });
    }
    for (const k of this.dropped.keys()) { if (this.dropped.size <= Kept.BLOCKS) break; this.dropped.delete(k); }
  }

  /** What was read there by revision `upTo`, when it was not read again after that. */
  get(place: string, upTo: number): { since: Since; block?: B } | undefined {
    const block = this.blocks.get(place)?.block, since = block ? { at: block.rev, layout: block.layout } : this.dropped.get(place);
    return since && since.at <= upTo ? { since, block } : undefined;
  }
}

/** The latest changes of this page by their cells: the person knows what they put there, also when that was never
 *  read. */
export class Mine {
  private areas: { sheet: number; area: CellArea; since: Since; but?: CellArea }[] = [];
  private records = new Map<string, Since>();
  /** Sheets by id and Tables by name that it made of what the person had before them. */
  private made = new Map<number | string, Since>();

  make(what: number | string, since: Since): void { this.made.set(what, since); }
  /** `since`: the revision of the change, and how the cells lay after it. `but`: cells of `area` that it left alone. */
  cells(sheet: number, area: CellArea, since: Since, but?: CellArea): void {
    this.areas.unshift({ sheet, area, since, but });
    if (this.areas.length > 1000) this.areas.pop();
  }
  record(table: string, record: number, column: string, since: Since): void {
    const key = `${record}:${table}:${column}`;
    this.records.delete(key);
    this.records.set(key, since);
    if (this.records.size > 10_000) for (const old of this.records.keys()) { this.records.delete(old); break; }
  }
  inCell(sheet: number, r: number, c: number): Since {
    return this.areas.find((x) => x.sheet === sheet && areaContains(x.area, r, c) && !(x.but && areaContains(x.but, r, c)))?.since ?? this.made.get(sheet) ?? NEVER;
  }
  inRecord(table: string, record: number, column: string): Since { return this.records.get(`${record}:${table}:${column}`) ?? this.made.get(table) ?? NEVER; }
}
