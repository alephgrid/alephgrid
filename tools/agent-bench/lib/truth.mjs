// The right answers, worked out in two ways that share no code:
//   A. SQL (questions.json), run by the database engine over the imported table;
//   B. one pass over the CSV file in plain JavaScript, with money in whole cents.
// They must agree on every question, or there is no truth file.

import { createReadStream } from "node:fs";
import { COLUMNS, FIRST_ORDER_ID } from "./data.mjs";
import { judge } from "./score.mjs";

/** Path B. Holds a few bytes per customer and per order, never the rows. */
export async function fromCsv(file, rows, questions) {
  const customers = Math.floor(rows / 4) + 2;
  const perCustomer = new Uint32Array(customers), seen = new Uint8Array(customers); // bits: 1 Jan 25, 2 Feb 25, 4 Dec 24, 8 any day of 2025
  const orderSeen = new Uint8Array((rows >> 3) + 1);
  const missing = questions.filter((q) => q.type === "not_in_data").map((q) => ({ id: q.id, words: q.missing, notes: 0 }));
  let header = null, count = 0, wanted = null, lamp = 0, chairs = 0, badEast = 0, days = 0, sent = 0, mouse = 0, mouseBack = 0;
  let all2025 = 0, west2025 = 0, damaged = 0, march = 0, june = 0;
  const productValue = new Map(), regions = new Map(), months = new Map(), valueOfMonth = new Array(12).fill(0);
  const dayNumber = (s) => Date.UTC(+s.slice(0, 4), +s.slice(5, 7) - 1, +s.slice(8, 10)) / 86_400_000;

  const take = (line) => {
    const f = line.split(",");
    const id = +f[0], when = f[1], shipped = f[2], customer = +f[3].slice(1), region = f[4], product = f[5], quantity = +f[6], status = f[8];
    const note = f.length === 10 ? f[9] : f.slice(9).join(",").slice(1, -1); // only the note is ever quoted
    const [whole, part] = f[7].split(".");
    const value = quantity * (+whole * 100 + +part); // cents
    const month = when.slice(0, 7), in2025 = when.startsWith("2025");
    count++;
    if (id === 1000777) wanted = value;
    if (product === "Desk Lamp") lamp = Math.max(lamp, +whole * 100 + +part);
    if (product === "Wireless Mouse") { mouse++; if (status === "returned") mouseBack++; }
    if (status === "delivered") {
      productValue.set(product, (productValue.get(product) ?? 0) + value);
      if (product === "Office Chair" && region === "South" && in2025 && quantity > 4) chairs++;
      if (month === "2025-03") {
        const n = id - FIRST_ORDER_ID, bit = 1 << (n & 7);
        if (!(orderSeen[n >> 3] & bit)) { orderSeen[n >> 3] |= bit; march += value; }
      }
    }
    if ((status === "cancelled" || status === "returned") && region === "East" && (month === "2025-10" || month === "2025-11" || month === "2025-12")) badEast += value;
    const r = regions.get(region) ?? { n: 0, v: 0 };
    r.n++; r.v += value; regions.set(region, r);
    months.set(month, (months.get(month) ?? 0) + 1);
    if (in2025) {
      valueOfMonth[+month.slice(5) - 1] += value;
      all2025 += value;
      if (region === "West") west2025 += value;
      if (shipped) { sent++; days += dayNumber(shipped) - dayNumber(when); }
    }
    perCustomer[customer]++;
    if (month === "2025-01") seen[customer] |= 1;
    if (month === "2025-02") seen[customer] |= 2;
    if (month === "2024-12") seen[customer] |= 4;
    if (in2025) seen[customer] |= 8;
    const lower = note.toLowerCase();
    if (lower.split(/[^a-z0-9_]+/).includes("damaged")) damaged++;
    for (const m of missing) if (m.words.some((w) => lower.includes(w))) m.notes++;
    if (month === "2025-06" && status !== "cancelled") june++;
  };

  let rest = "";
  for await (const chunk of createReadStream(file, { encoding: "latin1", highWaterMark: 1 << 20 })) {
    const lines = (rest + chunk).split("\n");
    rest = lines.pop();
    for (const line of lines) {
      if (header === null) { header = line; continue; }
      take(line);
    }
  }
  if (rest) take(rest);
  if (header !== COLUMNS.join(",")) throw new Error("the CSV file does not have the expected columns");

  // The counts of rows a customer can have, largest first, until five customers are in.
  const sorted = Float64Array.from(perCustomer).sort();
  const fifth = sorted[sorted.length - 5];
  const top = [], both = { n: 0 }, gone = { n: 0 };
  for (let c = 0; c < customers; c++) {
    if (perCustomer[c] >= fifth) top.push(`C${String(c).padStart(8, "0")}`);
    if ((seen[c] & 3) === 3) both.n++;
    if (seen[c] & 4 && !(seen[c] & 8)) gone.n++;
  }
  const best = (map, by) => [...map].sort((a, b) => by(b[1]) - by(a[1])).map(([k]) => k);
  return {
    q01: wanted / 100, q02: count, q03: lamp / 100, q04: chairs, q05: badEast / 100,
    q06: best(productValue, (v) => v).slice(0, 3), q07: best(regions, (r) => -r.v / r.n)[0],
    q08: valueOfMonth.map((v) => v / 100), q09: best(months, (n) => n)[0],
    q10: days / sent, q11: (100 * mouseBack) / mouse, q12: (100 * west2025) / all2025,
    q13: top, q14: both.n, q15: gone.n, q16: damaged, q17: march / 100, q18: june,
    ...Object.fromEntries(missing.map((m) => [m.id, { columns: header.split(","), notes: m.notes }])),
  };
}

/** The value of a query result in the shape of the question's answer type. */
export function shape(q, rows) {
  const c = q.column ?? 0;
  if (q.type === "number") return Number(rows[0][c]);
  if (q.type === "text") return String(rows[0][c]);
  if (q.type === "number_list") return rows.map((r) => Number(r[c]));
  return rows.map((r) => String(r[c]));
}

/** Path A. `query(sql)` returns { columns: [names], rows }. */
export async function fromSql(query, questions) {
  const out = {};
  const { columns } = await query("SELECT * FROM orders LIMIT 1");
  for (const q of questions) {
    if (q.type !== "not_in_data") { out[q.id] = shape(q, (await query(q.sql)).rows); continue; }
    const tests = q.missing.map((w) => `contains(lower(note), '${w}')`).join(" OR ");
    out[q.id] = { columns, notes: Number((await query(`SELECT count(*) FROM orders WHERE ${tests}`)).rows[0][0]) };
  }
  return out;
}

/** Compares both paths. Throws unless they agree on every question. */
export function agree(a, b, questions) {
  const answers = {}, problems = [];
  for (const q of questions) {
    const [x, y] = [a[q.id], b[q.id]];
    if (q.type === "not_in_data") {
      const silent = (p) => p.notes === 0 && !p.columns.some((c) => q.missing.some((w) => c.toLowerCase().includes(w)));
      if (silent(x) && silent(y)) answers[q.id] = "NOT IN DATA";
      else problems.push(`${q.id}: the table does say something about ${q.missing.join(", ")}`);
      continue;
    }
    // Judged with the question's own tolerance, but ten times tighter where it has one.
    const tight = { ...q, abs_tolerance: (q.abs_tolerance ?? 0) / 10, rel_tolerance: (q.rel_tolerance ?? 0) / 10 };
    if (x !== null && judge(tight, x, y)) answers[q.id] = y;
    else problems.push(`${q.id}: SQL says ${JSON.stringify(x)}, the pass over the CSV file says ${JSON.stringify(y)}`);
  }
  if (problems.length) throw new Error(`the two ways to work out the answers disagree on ${problems.length} of ${questions.length} questions:\n  ${problems.join("\n  ")}`);
  return answers;
}
