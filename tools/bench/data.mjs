// Test data for the timing harness: made-up orders, the same bytes for the same row count.
// Plain Node, fixed seed, no packages.
//
// Money is always a multiple of 0.25. Such numbers and their sums are exact in a DOUBLE, so
// a sum is the same whatever order the engine adds the rows in, and results can be compared
// exactly instead of with a tolerance.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

export const TABLE = "orders";
export const COLUMNS = ["order_id", "ordered_at", "region", "product", "customer_id", "quantity", "unit_price", "amount", "status", "note"];
export const REGIONS = ["North", "South", "East", "West", "Central", "Coastal", "Islands", "Export"];
const SEED = 20261228;
const VERSION = 1; // raise it when the generator changes: old files are then made again

function prng(seed) { // mulberry32
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** 2,000 made-up words of 2 to 9 letters or so: text that compresses about like prose. */
function vocabulary(rand) {
  const heads = "b c d f g h k l m n p r s t v w st tr ch sh".split(" ");
  const vowels = "a e i o u ai ea ou".split(" ");
  const tails = ["", "n", "r", "s", "t"];
  const pick = (list) => list[Math.floor(rand() * list.length)];
  const words = new Set();
  while (words.size < 2000) {
    let w = "";
    for (let k = pick([1, 2, 2, 3]); k > 0; k--) w += pick(heads) + pick(vowels);
    words.add(w + pick(tails));
  }
  return [...words];
}

/** Writes the CSV and returns its size and SHA-256. */
export function writeCsv(file, rows) {
  const rand = prng(SEED);
  const words = vocabulary(rand);
  const int = (n) => Math.floor(rand() * n);
  const customers = Math.max(1000, Math.floor(rows / 10));
  const start = Date.UTC(2023, 0, 1);
  const sha = crypto.createHash("sha256");
  const fd = fs.openSync(file, "w");
  let bytes = 0;
  const write = (text) => {
    const b = Buffer.from(text);
    sha.update(b);
    fs.writeSync(fd, b);
    bytes += b.length;
  };
  let chunk = COLUMNS.join(",") + "\n";
  for (let i = 0; i < rows; i++) {
    // Three years, in order.
    const at = new Date(start + Math.floor((i / rows) * 94_608_000) * 1000).toISOString();
    const quantity = 1 + int(20);
    const price = (4 + int(1996)) / 4;
    const s = int(100);
    const status = s < 5 ? "returned" : s < 15 ? "pending" : s < 35 ? "shipped" : "delivered";
    const length = 20 + int(41);
    let note = words[int(2000)];
    while (note.length < length) note += " " + words[int(2000)];
    note = note.slice(0, length);
    if (note.endsWith(" ")) note = note.slice(0, -1) + "x";
    chunk += `${i + 1},${at.slice(0, 10)} ${at.slice(11, 19)},${REGIONS[int(8)]},P-${String(int(500)).padStart(3, "0")},${1 + int(customers)},${quantity},${price.toFixed(2)},${(quantity * price).toFixed(2)},${status},${note}\n`;
    if (chunk.length > 1 << 20) {
      write(chunk);
      chunk = "";
    }
  }
  write(chunk);
  fs.closeSync(fd);
  return { bytes, sha256: sha.digest("hex") };
}

// ------------------------------------------------------------------ the second Table

/** The columns of the small Table and their types in the engine. `dec` is typed by a query. */
export const KINDS = { key: "BIGINT", big: "BIGINT", grp: "VARCHAR", label: "VARCHAR", num: "DOUBLE", dec: "DECIMAL(18,2)", day: "DATE", at: "TIMESTAMP", flag: "BOOLEAN" };
export const KINDS_ROWS = 3000;

/**
 * A small Table with the values the big one lacks: empty cells in every kind of column,
 * negative numbers, cents that a DOUBLE does not hold exactly, integers beyond 2^53, equal
 * values, text with commas, quotes, line breaks, other alphabets and 20,000 characters. No
 * column is in order. Returns the rows as the server must send them, and the CSV text.
 */
export function kinds() {
  const rand = prng(SEED + 1);
  const int = (n) => Math.floor(rand() * n);
  const pick = (list) => list[int(list.length)];
  const keys = Array.from({ length: KINDS_ROWS }, (_, i) => i + 1);
  for (let i = keys.length - 1; i > 0; i--) {
    const j = int(i + 1);
    [keys[i], keys[j]] = [keys[j], keys[i]];
  }
  const odd = ["a, b", 'say "hi"', "line one\nline two", "Ærø", "élan", "Élan", "žluťoučký kůň", "東京, 日本", "नमस्ते", "😀 ok", "it's", "=1+1", "-5", " space before", "NULL", "semi;colon", "tab\there", "back\\slash"];
  const groups = ["b", "A", "a", "é", "Z", "zz", "Ω"];
  const two = (n) => String(n).padStart(2, "0");
  const rows = keys.map((key, i) => {
    const empty = () => int(12) === 0;
    const cents = () => int(200_001) - 100_000;
    let label = empty() ? null : `${pick(odd)} ${int(900)}`;
    if (i % 600 === 7) label = `long ${i} ${"wörd, ".repeat(3300)}end`;
    const day = `20${two(20 + int(6))}-${two(1 + int(12))}-${two(1 + int(28))}`;
    return [
      key,
      empty() ? null : String((int(2) ? 1n : -1n) * (2n ** 60n + BigInt(int(1000)))),
      empty() ? null : pick(groups),
      label,
      empty() ? null : cents() / 100,
      empty() ? null : (cents() / 100).toFixed(2),
      empty() ? null : day,
      empty() ? null : `${day} ${two(int(24))}:${two(int(60))}:${two(1 + int(59))}`,
      empty() ? null : int(2) === 1,
    ];
  });
  const cell = (v) => (v === null ? "" : /[",\n]/.test(String(v)) || /^\s/.test(String(v)) ? `"${String(v).replaceAll('"', '""')}"` : String(v));
  const csv = `${Object.keys(KINDS).join(",")}\n${rows.map((r) => r.map(cell).join(",")).join("\n")}\n`;
  return { rows, csv, sha256: crypto.createHash("sha256").update(csv).digest("hex") };
}

// ------------------------------------------------------------------ files

/**
 * The CSV and Parquet files for this row count, made when they are missing. The program
 * writes the Parquet file (`toParquet(csv, parquet)`); it is kept, so that a "before" and an
 * "after" run with the same folder import the same bytes.
 */
export async function ensureData(dir, rows, toParquet) {
  const info = path.join(dir, `orders-${rows}.json`);
  const csv = path.join(dir, `orders-${rows}.csv`);
  const parquet = path.join(dir, `orders-${rows}.parquet`);
  if (fs.existsSync(info)) {
    const known = JSON.parse(fs.readFileSync(info, "utf8"));
    if (known.version === VERSION && fs.existsSync(csv) && fs.existsSync(parquet)) return { ...known, csv, parquet };
  }
  fs.mkdirSync(dir, { recursive: true });
  const made = writeCsv(csv, rows);
  await toParquet(csv, parquet);
  const known = { version: VERSION, rows, csv_sha256: made.sha256, csv_bytes: made.bytes, parquet_sha256: await fileSha(parquet), parquet_bytes: fs.statSync(parquet).size };
  fs.writeFileSync(info, JSON.stringify(known, null, 2) + "\n");
  return { ...known, csv, parquet };
}

export async function fileSha(file) {
  const sha = crypto.createHash("sha256");
  for await (const b of fs.createReadStream(file, { highWaterMark: 1 << 20 })) sha.update(b);
  return sha.digest("hex");
}
