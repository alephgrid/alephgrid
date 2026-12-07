// Receipt log checks that run in the browser (docs/SECURITY.md, "Receipt log" and "Public
// receipt page"): RFC 6962 / 9162 Merkle proofs with SHA-256, and C2SP signed notes with
// Ed25519, all through WebCrypto. They mirror crates/alephgrid-auth/src/{merkle,note}.rs and
// are tested against a vector those make (web/src/verify/vector.json, check.test.mjs).
// No imports: the public page and node's test run load this file as it is.

export function bytes(b64: string): Uint8Array {
  const s = atob(b64);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

export function same(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

async function sha256(parts: Uint8Array[]): Promise<Uint8Array> {
  const buf = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) { buf.set(p, at); at += p.length; }
  return new Uint8Array(await crypto.subtle.digest("SHA-256", buf));
}

/** RFC 6962 leaf hash: SHA-256(0x00 || entry). */
export function leafHash(entry: string): Promise<Uint8Array> {
  return sha256([new Uint8Array([0]), new TextEncoder().encode(entry)]);
}

function node(left: Uint8Array, right: Uint8Array): Promise<Uint8Array> {
  return sha256([new Uint8Array([1]), left, right]);
}

// Sizes stay below 2^53, so plain numbers (not 32-bit operators) do the shifts.
const odd = (n: number) => n % 2 === 1;
const half = (n: number) => Math.floor(n / 2);

/** RFC 9162 §2.1.3.2: the root that `proof` gives for leaf `index` in the tree of `size`, or
 *  null when the proof has the wrong length. */
export async function rootFromInclusion(leaf: Uint8Array, index: number, size: number, proof: Uint8Array[]): Promise<Uint8Array | null> {
  if (index >= size) return null;
  let fn = index, sn = size - 1;
  let r = leaf;
  for (const p of proof) {
    if (sn === 0) return null;
    if (odd(fn) || fn === sn) {
      r = await node(p, r);
      if (!odd(fn)) while (!odd(fn) && fn !== 0) { fn = half(fn); sn = half(sn); }
    } else {
      r = await node(r, p);
    }
    fn = half(fn);
    sn = half(sn);
  }
  return sn === 0 ? r : null;
}

/** RFC 9162 §2.1.4.2: the tree of `oldSize` with `oldRoot` is a prefix of the tree of `newSize`. */
export async function verifyConsistency(oldSize: number, newSize: number, oldRoot: Uint8Array, newRoot: Uint8Array, proof: Uint8Array[]): Promise<boolean> {
  if (oldSize > newSize) return false;
  if (oldSize === newSize) return proof.length === 0 && same(oldRoot, newRoot);
  if (oldSize === 0) return proof.length === 0;
  const path = (oldSize & (oldSize - 1)) === 0 ? [oldRoot, ...proof] : proof;
  if (!path.length) return false;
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

/** A signed note (C2SP): its text (through the blank line's newline) and signature lines. */
export type Note = { text: string; origin: string; size: number; root: string; sigs: { name: string; raw: Uint8Array }[] };

export function parseNote(note: string): Note | null {
  const cut = note.indexOf("\n\n");
  if (cut < 0) return null;
  const text = note.slice(0, cut + 1);
  const [origin, size, root] = text.split("\n");
  if (!origin || !/^\d+$/.test(size ?? "") || !root) return null;
  const sigs: Note["sigs"] = [];
  for (const line of note.slice(cut + 2).split("\n")) {
    const m = /^— (\S+) (\S+)$/.exec(line);
    if (!m) continue;
    try { sigs.push({ name: m[1], raw: bytes(m[2]) }); } catch { /* not base64: not a signature */ }
  }
  return { text, origin, size: Number(size), root, sigs };
}

/** A verifier key (`name+keyid+base64(type || key)`): its name, key id, type and public key. */
export type VerifierKey = { name: string; keyId: Uint8Array; type: number; key: Uint8Array };

export function parseVerifierKey(vkey: string): VerifierKey | null {
  const parts = vkey.split("+");
  if (parts.length !== 3 || !/^[0-9a-f]{8}$/.test(parts[1])) return null;
  let raw: Uint8Array;
  try { raw = bytes(parts[2]); } catch { return null; }
  if (raw.length !== 33) return null;
  const keyId = new Uint8Array(parts[1].match(/../g)!.map((h) => parseInt(h, 16)));
  return { name: parts[0], keyId, type: raw[0], key: raw.slice(1) };
}

/** Whether this browser verifies Ed25519 through WebCrypto. */
export async function hasEd25519(): Promise<boolean> {
  try {
    await crypto.subtle.importKey("raw", new Uint8Array(32), { name: "Ed25519" }, false, ["verify"]);
    return true;
  } catch { return false; }
}

async function ed25519(key: Uint8Array, sig: Uint8Array, msg: string): Promise<boolean> {
  const k = await crypto.subtle.importKey("raw", new Uint8Array(key), { name: "Ed25519" }, false, ["verify"]);
  return crypto.subtle.verify({ name: "Ed25519" }, k, new Uint8Array(sig), new TextEncoder().encode(msg));
}

/** Whether `note` carries a valid signature of the Ed25519 key `vkey` (type 0x01). */
export async function verifySigned(note: Note, vkey: VerifierKey): Promise<boolean> {
  if (vkey.type !== 0x01) return false;
  for (const s of note.sigs) {
    if (s.name !== vkey.name || s.raw.length !== 68 || !same(s.raw.slice(0, 4), vkey.keyId)) continue;
    if (await ed25519(vkey.key, s.raw.slice(4), note.text)) return true;
  }
  return false;
}

/** The time (seconds) of a valid cosignature of witness key `vkey` (type 0x04) on `note`,
 *  over `cosignature/v1\ntime <t>\n<text>`; null when it has none. */
export async function verifyCosigned(note: Note, vkey: VerifierKey): Promise<number | null> {
  if (vkey.type !== 0x04) return null;
  for (const s of note.sigs) {
    if (s.name !== vkey.name || s.raw.length !== 76 || !same(s.raw.slice(0, 4), vkey.keyId)) continue;
    const time = Number(new DataView(s.raw.buffer, s.raw.byteOffset + 4, 8).getBigUint64(0));
    if (await ed25519(vkey.key, s.raw.slice(12), `cosignature/v1\ntime ${time}\n${note.text}`)) return time;
  }
  return null;
}
