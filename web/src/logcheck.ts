// The receipt log as the approver's browser sees it (docs/SECURITY.md, "Receipt log"). The
// browser keeps the last checkpoint it saw (origin, size, root) and, on each visit, asks the
// server for a consistency proof from it to the published one, and checks that proof itself
// (RFC 9162, SHA-256 in the browser). A log that shrank, or that shows another root for a size
// already seen, cannot pass: that is what a rewrite of history or a split view looks like.

const KEY = "alephgrid.log.checkpoint";

type Seen = { origin: string; size: number; root: string };
export type LogCheck = { ok: boolean; size: number; text: string };

function bytes(b64: string): Uint8Array {
  const s = atob(b64);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

function same(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

async function node(left: Uint8Array, right: Uint8Array): Promise<Uint8Array> {
  const buf = new Uint8Array(1 + left.length + right.length);
  buf[0] = 1;
  buf.set(left, 1);
  buf.set(right, 1 + left.length);
  return new Uint8Array(await crypto.subtle.digest("SHA-256", buf));
}

/** RFC 9162 §2.1.4.2: the tree of `oldSize` with `oldRoot` is a prefix of the tree of `newSize`. */
export async function verifyConsistency(oldSize: number, newSize: number, oldRoot: Uint8Array, newRoot: Uint8Array, proof: Uint8Array[]): Promise<boolean> {
  if (oldSize > newSize) return false;
  if (oldSize === newSize) return proof.length === 0 && same(oldRoot, newRoot);
  if (oldSize === 0) return proof.length === 0;
  const path = (oldSize & (oldSize - 1)) === 0 ? [oldRoot, ...proof] : proof;
  if (!path.length) return false;
  // Sizes stay below 2^53, so plain numbers (not 32-bit operators) do the shifts.
  const odd = (n: number) => n % 2 === 1;
  const half = (n: number) => Math.floor(n / 2);
  let fn = oldSize - 1, sn = newSize - 1;
  while (odd(fn)) { fn = half(fn); sn = half(sn); }
  let fr = path[0], sr = path[0];
  for (const c of path.slice(1)) {
    if (sn === 0) return false;
    if (odd(fn) || fn === sn) {
      fr = await node(c, fr);
      sr = await node(c, sr);
      if (!odd(fn)) while (!odd(fn) && fn !== 0) { fn = half(fn); sn = half(sn); }
    } else {
      sr = await node(sr, c);
    }
    fn = half(fn);
    sn = half(sn);
  }
  return sn === 0 && same(fr, oldRoot) && same(sr, newRoot);
}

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
