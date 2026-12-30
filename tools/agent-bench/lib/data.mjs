// The made-up orders table: the same seed and the same number of rows give the same bytes.

import { createWriteStream } from "node:fs";
import { once } from "node:events";

export const COLUMNS = ["order_id", "ordered_at", "shipped_on", "customer_id", "region", "product", "quantity", "unit_price", "status", "note"];
export const MIN_ROWS = 20_000;
export const FIRST_ORDER_ID = 1_000_000;

// name, price in cents, share of rows, share of its rows that were returned
const PRODUCTS = [
  ["Standing Desk", 41900, 6, 0.05],
  ["Office Chair", 18900, 10, 0.08],
  ["Monitor 27 inch", 23900, 9, 0.06],
  ["Laptop Stand", 3900, 9, 0.03],
  ["Desk Lamp", 2900, 12, 0.04],
  ["Wireless Mouse", 2400, 14, 0.09],
  ["Keyboard", 5900, 12, 0.05],
  ["Headset", 7900, 10, 0.07],
  ["Webcam", 6400, 8, 0.06],
  ["Filing Cabinet", 12900, 3, 0.02],
  ["Whiteboard", 8400, 3, 0.03],
  ["Notebook Pack", 1200, 5, 0.01],
];
// name, share of rows, price level
const REGIONS = [["North", 24, 1.0], ["South", 22, 0.98], ["East", 21, 1.04], ["West", 18, 1.08], ["Central", 15, 0.9]];
// How busy each month is, from January 2024 to December 2025.
const MONTHS = [80, 78, 88, 90, 95, 92, 86, 84, 96, 104, 126, 118, 92, 90, 101, 103, 109, 106, 99, 97, 110, 120, 149, 137];
const OPENINGS = [
  "Customer asked for morning delivery", "Leave with the neighbour at number 12", "Repeat order, same address as before",
  "Call the front desk on arrival", "Gift wrap requested, no invoice inside", "Deliver to the loading dock",
  "Asked about bulk discount next time", "Second floor, no lift in the building", "Address checked by phone", "Prefers contact by email",
];
// One row in 25 gets one of these. "Undamaged" is there on purpose: it is another word.
const DAMAGE = ["Box damaged on arrival", "Item DAMAGED, photo received", "Corner damaged, customer kept it", "Arrived undamaged, thanks sent", "Damaged label, parcel was fine"];

// Customers with a planted number of rows, so that fifth place is a tie at every size.
export const KEY_ACCOUNTS = [60, 56, 52, 48, 44, 44, 44];
const KEY_IDS = KEY_ACCOUNTS.map((_, i) => 101 + i * 37);

/** sfc32: small, fast and the same everywhere. */
function random(seed) {
  let a = 0x9e3779b9, b = 0x243f6a88, c = 0xb7e15162, d = seed >>> 0;
  const next = () => {
    const t = (((a + b) | 0) + d) | 0;
    d = (d + 1) | 0;
    a = b ^ (b >>> 9);
    b = (c + (c << 3)) | 0;
    c = (c << 21) | (c >>> 11);
    c = (c + t) | 0;
    return (t >>> 0) / 4294967296;
  };
  for (let i = 0; i < 20; i++) next();
  return next;
}

function chooser(weights) {
  const total = weights.reduce((a, b) => a + b, 0);
  let sum = 0;
  const ends = weights.map((w) => (sum += w / total));
  ends[ends.length - 1] = 1;
  return (x) => { let i = 0; while (x >= ends[i]) i++; return i; };
}

const two = (n) => (n < 10 ? `0${n}` : String(n));
const DAY = 86_400_000;
const isoDay = (ms) => { const d = new Date(ms); return `${d.getUTCFullYear()}-${two(d.getUTCMonth() + 1)}-${two(d.getUTCDate())}`; };

/** Writes `rows` rows to `file` as CSV. Returns what was written. */
export async function writeCsv(file, rows, seed) {
  if (!Number.isInteger(rows) || rows < MIN_ROWS) throw new Error(`--rows must be a whole number of at least ${MIN_ROWS}`);
  const next = random(seed);
  const product = chooser(PRODUCTS.map((p) => p[2])), region = chooser(REGIONS.map((r) => r[1]));
  const monthTotal = MONTHS.reduce((a, b) => a + b, 0);
  const starts = MONTHS.map((_, m) => Date.UTC(2024, m, 1)).concat(Date.UTC(2026, 0, 1));
  const cumulative = [0];
  for (const m of MONTHS) cumulative.push(cumulative.at(-1) + m / monthTotal);
  cumulative[MONTHS.length] = 1;

  const customers = Math.floor(rows / 4);
  const planted = KEY_ACCOUNTS.reduce((a, b) => a + b, 0);
  const stride = Math.floor(rows / planted);
  const left = [...KEY_ACCOUNTS];
  let turn = 0, plantedSoFar = 0;

  const out = createWriteStream(file, { highWaterMark: 1 << 20 });
  let failure = null;
  out.on("error", (e) => { failure = e; });
  let block = COLUMNS.join(",") + "\n", bytes = 0, order = FIRST_ORDER_ID, month = 0;
  const recent = new Array(64).fill(null); // lines that may be recorded twice
  for (let i = 0; i < rows; i++) {
    let line = null;
    if (i % 200 === 199) {
      // This order was recorded a second time: an exact copy of an earlier row.
      for (let back = 40; back < 60 && !line; back++) line = recent[(i - back) % 64];
    }
    if (line) {
      recent[i % 64] = null;
    } else {
      // Rows come roughly in the order of time, as in an export of a real system.
      const at = (i + 0.5) / rows;
      while (at >= cumulative[month + 1]) month++;
      const share = (at - cumulative[month]) / (cumulative[month + 1] - cumulative[month]);
      const length = starts[month + 1] - starts[month];
      let ms = starts[month] + share * length + (next() - 0.5) * DAY;
      ms = Math.min(Math.max(ms, starts[month]), starts[month + 1] - 1000);
      const day = isoDay(ms), sec = Math.floor((ms % DAY) / 1000);
      const time = `${two(Math.floor(sec / 3600))}:${two(Math.floor(sec / 60) % 60)}:${two(sec % 60)}`;

      const isPlanted = plantedSoFar < planted && i >= plantedSoFar * stride + 5;
      let customer;
      if (isPlanted) {
        while (left[turn % left.length] === 0) turn++;
        const k = turn++ % left.length;
        left[k]--; plantedSoFar++;
        customer = KEY_IDS[k];
      } else {
        customer = 1 + Math.floor(next() * customers);
        if (KEY_IDS.includes(customer)) customer++;
      }
      const p = PRODUCTS[product(next())], r = REGIONS[region(next())];
      const quantity = 1 + Math.floor(next() * next() * 12);
      const cents = Math.round(p[1] * r[2] * (0.9 + 0.2 * next()));
      const s = next();
      const status = s < 0.02 ? "" : s < 0.09 ? "cancelled" : s < 0.13 ? "processing" : s < 0.2 ? "shipped" : s < 0.2 + p[3] ? "returned" : "delivered";
      const sent = status === "shipped" || status === "delivered" || status === "returned" || (status === "" && next() < 0.5);
      const shipped = sent ? isoDay(ms + (1 + Math.floor(next() * next() * 9)) * DAY) : "";
      let note = next() < 0.04 ? DAMAGE[Math.floor(next() * DAMAGE.length)] : OPENINGS[Math.floor(next() * OPENINGS.length)];
      if (next() < 0.6) note += `; ref ${10000 + Math.floor(next() * 90000)}`;
      const cell = note.includes(",") ? `"${note}"` : note;
      line = `${order++},${day} ${time},${shipped},C${String(customer).padStart(8, "0")},${r[0]},${p[0]},${quantity},${Math.floor(cents / 100)}.${two(cents % 100)},${status},${cell}\n`;
      recent[i % 64] = isPlanted ? null : line;
    }
    block += line;
    if (block.length > 1 << 20) {
      bytes += block.length; // every character is ASCII
      if (!out.write(block, "latin1")) await once(out, "drain");
      block = "";
      if (failure) throw failure;
    }
  }
  bytes += block.length;
  out.end(block, "latin1");
  await once(out, "finish");
  if (failure) throw failure;
  if (plantedSoFar !== planted) throw new Error("the planted customers do not fit in this number of rows");
  return { rows, seed, bytes, orders: order - FIRST_ORDER_ID, repeated_rows: rows - (order - FIRST_ORDER_ID) };
}
