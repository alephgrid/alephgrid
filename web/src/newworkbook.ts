// A workbook made only to put data in ("Get data" or a file on the home page). Until something is
// added it is unused: when the person cancels or leaves, it goes without a trash entry.
//
// Its id is kept in storage and a lock is held while the page that made it is open. A page that
// was closed or reloaded cannot clean up after itself, so the next home page removes the unused
// workbooks whose lock is free.

import { api } from "./api";
import { numberedName } from "./format";
import { store, stored, unstore } from "./storage";

const KEY = "alephgrid-unused-workbooks";
const lockName = (id: string) => `alephgrid-unused-${id}`;

const ids = (): string[] => {
  try {
    const v: unknown = JSON.parse(stored(KEY) ?? "[]");
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  } catch { return []; }
};
const write = (list: string[]) => (list.length ? store(KEY, JSON.stringify(list)) : unstore(KEY));

/** The locks this page holds, by workbook. */
const held = new Map<string, () => void>();
/** Removals under way: the home page waits for them before it lists the workbooks. */
const going = new Set<Promise<void>>();

/** The name of a new workbook nobody named yet: numbered, so that two can be told apart. */
export const untitledName = async (): Promise<string> => numberedName("Untitled workbook", (await api.list().catch(() => [])).map((w) => w.name));

/** Make a workbook that goes again unless `keepWorkbook` is called for it. */
export async function unusedWorkbook(name: string, space?: string | null): Promise<string> {
  const { id } = await api.create(name, space);
  write([...ids(), id]);
  void navigator.locks?.request(lockName(id), () => new Promise<void>((free) => held.set(id, free))).catch(() => { /* no lock: it is only not cleaned up */ });
  return id;
}

const forget = (id: string) => {
  write(ids().filter((x) => x !== id));
  held.get(id)?.();
  held.delete(id);
};

/** Something was put in the workbook, or a person opened it: it stays. */
export function keepWorkbook(id: string): void {
  if (ids().includes(id)) forget(id);
}

/** Remove the workbook if nothing was put in it. */
export function dropUnused(id: string): Promise<void> {
  if (!ids().includes(id)) return Promise.resolve();
  forget(id);
  const work = api.remove(id).then(() => api.purge(id)).then(() => {}, () => { /* gone already, or it shows in the list */ });
  going.add(work);
  return work.finally(() => going.delete(work));
}

/** Before the home page lists the workbooks: finish removals, and remove what closed pages left. */
export async function sweepUnused(): Promise<void> {
  await Promise.all(going);
  const left = ids().filter((id) => !held.has(id));
  if (!left.length || !navigator.locks) return;
  const books = await api.list().catch(() => null);
  if (!books) return;
  for (const id of left) {
    const w = books.find((b) => b.id === id);
    // Rows arrived just before the page closed: it is a workbook now.
    if (!w || w.summary?.rows) { forget(id); continue; }
    await navigator.locks.request(lockName(id), { ifAvailable: true }, (free) => (free ? dropUnused(id) : undefined));
  }
}
