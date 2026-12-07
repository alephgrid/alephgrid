// The receipt log as the approver's browser sees it (docs/SECURITY.md, "Receipt log"). The
// browser keeps the last checkpoint it saw (origin, size, root) and, on each visit, asks the
// server for a consistency proof from it to the published one, and checks that proof itself
// (RFC 9162, SHA-256 in the browser). A log that shrank, or that shows another root for a size
// already seen, cannot pass: that is what a rewrite of history or a split view looks like.

import { bytes, verifyConsistency } from "./verify/check";

const KEY = "alephgrid.log.checkpoint";

type Seen = { origin: string; size: number; root: string };
export type LogCheck = { ok: boolean; size: number; text: string };

/** Origin, size and root of a checkpoint note (C2SP): its first three lines. */
export function parseCheckpoint(note: string): Seen | null {
  const [origin, size, root] = note.split("\n");
  if (!origin || !/^\d+$/.test(size ?? "") || !root) return null;
  return { origin, size: Number(size), root };
}

function load(): Seen | null {
  try { return JSON.parse(localStorage.getItem(KEY) ?? "null") as Seen | null; } catch { return null; }
}

function keep(s: Seen): void {
  try { localStorage.setItem(KEY, JSON.stringify(s)); } catch { /* private window: nothing kept */ }
}

/** Check the published checkpoint against the one this browser kept; null when the server
 *  publishes none (no receipts yet, or not enough witness cosignatures). */
export async function checkLog(): Promise<LogCheck | null> {
  const res = await fetch("/log/checkpoint", { cache: "no-store" });
  if (!res.ok) return null;
  const cur = parseCheckpoint(await res.text());
  if (!cur) return { ok: false, size: 0, text: "The server's checkpoint could not be read." };
  const prev = load();
  if (!prev || prev.origin !== cur.origin) {
    keep(cur);
    return { ok: true, size: cur.size, text: `Checkpoint ${cur.size.toLocaleString()} kept by this browser; later visits check that the log only grows.` };
  }
  if (cur.size < prev.size) return { ok: false, size: cur.size, text: `The log holds ${cur.size.toLocaleString()} receipts; this browser saw ${prev.size.toLocaleString()}. History may have been removed.` };
  if (cur.size === prev.size) {
    return cur.root === prev.root
      ? { ok: true, size: cur.size, text: `The log is as this browser last saw it (${cur.size.toLocaleString()} receipts).` }
      : { ok: false, size: cur.size, text: "The log shows another history for a size this browser already saw." };
  }
  const p = await fetch(`/log/proof/consistency?old=${prev.size}&new=${cur.size}`, { cache: "no-store" });
  if (!p.ok) return { ok: false, size: cur.size, text: "The server gave no proof that the log only grew." };
  const proof = (await p.json()) as { new_root: string; proof: string[] };
  const ok = proof.new_root === cur.root && await verifyConsistency(prev.size, cur.size, bytes(prev.root), bytes(cur.root), proof.proof.map(bytes));
  if (!ok) return { ok: false, size: cur.size, text: "The log's proof that it only grew does not check out." };
  keep(cur);
  return { ok: true, size: cur.size, text: `The log only grew since this browser last looked: ${prev.size.toLocaleString()} → ${cur.size.toLocaleString()} receipts, checked here.` };
}
