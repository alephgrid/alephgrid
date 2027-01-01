// What a command is for. A person gives a command by what is on the screen, and somebody else can change
// the sheet before it is sent: while its menu is open, while its dialog asks something, while an entry made
// before it is still being saved. So what it names is taken once, when the menu opens or the key is pressed:
// the sheet, how its cells lay, which records were in its rows, and what the cells had.
//
// The page takes an `Aim` at every press and for every menu, whatever the command (`WorkbookScreen.takeAim`).
// A command cannot forget it: a layout, an arrangement of rows and ids of records go to the server only as
// `Seen` (see `Sent`), and only this file makes one. A change that names cells and has no layout to send is
// checked by the page before it goes (`Rpc.before`), against the aim there is then: it is sent at the press or from its
// dialog, and not from a queue.

import type { Rpc } from "./api";
import type { Params, OpName, SheetInfo } from "./protocol";
import type { SheetModel, TableArea } from "./sheetmodel";

declare const seen: unique symbol;
/** Tells the server what the person saw. */
export type Seen<T> = T & { readonly [seen]: true };
type Numbers = number | number[];

/** A `Seen` without an aim. `_why` says how else it is known that this names the cells or records that are meant. */
export const sure = <T extends Numbers>(value: T, _why: string): Seen<T> => value as Seen<T>;
/** Some of the ids. */
export const among = (ids: Seen<number[]>, from: number, to?: number): Seen<number[]> => ids.slice(from, to) as Seen<number[]>;

/** What a change says about the places it names. */
type Stamp = "layout" | "source_layout" | "generation";
/** Reads that only ask about records. */
type Asks = "table_rule_marks" | "record_places";
/** What a change calls the records that it is for. */
type Records = "records" | "source" | "target";
type IdsIn<P> = { [K in keyof P]-?: K extends Records ? NonNullable<P[K]> extends number[] ? K : never : never }[keyof P];
type Checked<T> = T extends { base?: unknown } ? Omit<T, "base"> & { base: T["base"] | undefined } : T;
type Cells<T> = T extends (infer C)[] ? Checked<C>[] : Checked<T>;
/** The parameters of an operation as a command gives them. A stamp and ids come from an `Aim`, or are left out in so
 *  many words; so is what a cell had, which the server compares. */
export type Sent<O extends OpName, P = Params<O>> = O extends Asks ? P
  : [keyof P & (Stamp | "inputs" | "edits" | "cells" | "input") | IdsIn<P>] extends [never] ? P
  : Omit<P, Stamp | "inputs" | "edits" | "input" | (O extends "area_write" ? "cells" : never) | IdsIn<P>>
    & { [K in keyof P & (Stamp | IdsIn<P>)]: Seen<NonNullable<P[K]>> | undefined }
    & { [K in keyof P & ("inputs" | "edits" | "input" | (O extends "area_write" ? "cells" : never))]: Cells<P[K]> };

/** What is open now. */
interface Page { sheets: SheetInfo[]; /** `sheets` has at least the changes up to this revision. */ at: number }

export class Aim {
  /** What the screen showed then, and the sheets there were. */
  private readonly was: SheetModel;
  private readonly page: Page;
  private over = false;

  constructor(private rpc: Rpc, private live: SheetModel, private now: () => Page) {
    this.was = live.picture();
    this.page = now();
  }

  /** Whether somebody else changed the sheet since, as far as the screen did not show it yet, or another
   *  sheet is open. Then the command goes by what there was; else by what there is now, where this person's own
   *  changes are in their places. */
  get past(): boolean { return this.over ||= this.live.info?.id !== this.was.info?.id || this.live.changedSince(this.was); }
  get model(): SheetModel { return this.past ? this.was : this.live; }
  /** What was on the screen at the press, whatever was read since. */
  get then(): SheetModel { return this.was; }
  private get listed(): Page { return this.past ? this.page : this.now(); }
  get sheets(): SheetInfo[] { return this.listed.sheets; }
  get listedAt(): number { return this.listed.at; }
  /** The id of the sheet that was open. */
  get sheet(): number | undefined { return this.was.info?.id; }

  /** How the cells in rows r0 to r1 of sheet `id` lay, or without rows the sheet as it was listed. Null when the
   *  screen had them from two layouts, undefined when there was no such sheet. */
  layout(id: number, r0?: number, r1 = r0): Seen<number> | null | undefined {
    const shown = r0 !== undefined && this.model.info?.id === id ? [...this.model.cells.layoutsIn(r0, Math.max(r0, r1!))] : [];
    return (shown.length > 1 ? null : shown[0] ?? this.sheets.find((s) => s.id === id)?.layout) as Seen<number> | null | undefined;
  }

  /** A Table of the open sheet as it was. */
  table(area: TableArea): TableArea | undefined { return this.past ? this.was.named(area.name) : area; }

  /** The arrangement in which rows r0 to r1 of a Table were shown (see `ViewInfo.generation`): undefined when none of
   *  them was read, null when they were from two. */
  generation(area: TableArea, r0: number, r1: number): Seen<number> | null | undefined {
    const t = this.table(area);
    if (!t) return null;
    const shown = t.cache.generations(Math.max(0, r0 - 1), Math.max(0, r1 - 1));
    return (!shown.size || (shown.size === 1 && shown.has(t.generation ?? NaN)) ? t.generation : null) as Seen<number> | null | undefined;
  }

  /** The ids of the records that were in rows r0 to r1 of a Table, wherever they are by now. Those that were
   *  never read are looked up, as long as the rows are arranged as they were: null when they are not. */
  async records(area: TableArea, r0: number, r1: number): Promise<Seen<number[]> | null> {
    const t = this.table(area), count = r1 - r0 + 1;
    if (!t) return null;
    const known = Array.from({ length: count }, (_, i) => t.record(r0 + i - 1));
    if (known.every((id) => id !== undefined)) return known as Seen<number[]>;
    const generation = this.generation(area, r0, r1), { view_rev } = t.info;
    if (generation === null) return null;
    const now = await this.rpc.call("view_records", { view_id: area.info.view_id, start: r0 - 1, count });
    return now.view_rev === view_rev && (generation === undefined || now.generation === generation) && now.ids.length === count
      && known.every((id, i) => id === undefined || id === now.ids[i]) ? now.ids as Seen<number[]> : null;
  }
}
