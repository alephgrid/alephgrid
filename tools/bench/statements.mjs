#!/usr/bin/env node
// Lists the SQL statements the engine ran for one operation, with the time of each, and the
// plan with timings of the slowest one. Needs a program built with the `sql-profile` feature
// (see README.md); a normal build prints nothing and this stops with an error.
//
//   node tools/bench/statements.mjs --bin FILE --out DIR [--rows N] [--port P] [--memory 1GB] [--data DIR]

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { TABLE, ensureData } from "./data.mjs";
import { Client, Server, now, sleep } from "./lib.mjs";

const WORK = path.join(path.dirname(fileURLToPath(import.meta.url)), ".work");
const o = { rows: "2000000", port: "7931", memory: "1GB", data: path.join(WORK, "data") };
for (let i = 2; i < process.argv.length; i += 2) o[process.argv[i].slice(2)] = process.argv[i + 1];
if (!o.bin || !o.out) {
  console.error("usage: node tools/bench/statements.mjs --bin FILE --out DIR [--rows N] [--port P] [--memory SIZE] [--data DIR]");
  process.exit(2);
}
process.env.ALEPHGRID_SQL_PROFILE = "1"; // the server inherits it
const rows = Number(o.rows);
fs.mkdirSync(WORK, { recursive: true });
fs.mkdirSync(o.out, { recursive: true });
const dir = fs.mkdtempSync(path.join(WORK, "statements-"));
const log = path.join(dir, "server.log");
const server = new Server({ bin: path.resolve(o.bin), port: Number(o.port), memory: o.memory, dataDir: path.join(dir, "data"), log });

/** The JSON objects in the server's output from byte `from` on; other lines are skipped. */
function profiles(from) {
  const text = fs.readFileSync(log).subarray(from).toString();
  const found = [];
  const opening = /^\{/gm;
  for (let m = opening.exec(text); m; m = opening.exec(text)) {
    let depth = 0, quoted = false;
    for (let i = m.index; i < text.length; i++) {
      const ch = text[i];
      if (quoted) {
        if (ch === "\\") i++;
        else if (ch === '"') quoted = false;
      } else if (ch === '"') quoted = true;
      else if (ch === "{") depth++;
      else if (ch === "}" && --depth === 0) {
        found.push(JSON.parse(text.slice(m.index, i + 1)));
        opening.lastIndex = i + 1;
        break;
      }
    }
  }
  return found;
}

async function trace(name, f) {
  await sleep(500); // what the server still does for the step before
  const from = fs.statSync(log).size;
  const t = now();
  const value = await f();
  const ms = now() - t;
  await sleep(500);
  const list = profiles(from);
  if (!list.length) throw new Error("the server printed no statements: build it with --features sql-profile");
  fs.writeFileSync(path.join(o.out, `statements-${name}.txt`), report(name, ms, list));
  console.log(`${name}: ${list.length} statements, ${ms.toFixed(0)} ms`);
  return value;
}

const ms3 = (seconds) => (seconds * 1000).toFixed(3).padStart(10);
const oneLine = (sql, most) => {
  const t = sql.replace(/\s+/g, " ").trim();
  return t.length > most ? `${t.slice(0, most)} … (${t.length} characters)` : t;
};

/** An operator and those below it. Its time is added up over all threads. */
function plan(node, depth, out) {
  const info = Object.entries(node.extra_info ?? {}).filter(([k]) => k !== "Estimated Cardinality").map(([k, v]) => `${k}: ${oneLine([v].flat().join(", "), 200)}`).join("; ");
  const groups = node.total_row_groups_to_scan ? `, row groups ${node.row_groups_scanned} of ${node.total_row_groups_to_scan}` : "";
  const scanned = node.rows_scanned === undefined ? "" : `, scanned ${node.rows_scanned}${groups}`;
  out.push(`${ms3(node.timing)} ms  ${"  ".repeat(depth)}${node.type} -> ${node.intermediate_rows} rows${scanned}${info ? `  [${info}]` : ""}`);
  for (const child of node.children ?? []) plan(child, depth + 1, out);
}

function report(name, ms, list) {
  const sum = list.reduce((t, x) => t + x.query.total_time, 0);
  const planning = list.reduce((t, x) => t + (x.parser?.total_time ?? 0) + (x.planner?.total_time ?? 0) + (x.optimizer?.total_time ?? 0) + (x.physical_planner?.total_time ?? 0), 0);
  const main = list.reduce((a, x) => (x.query.total_time > a.query.total_time ? x : a));
  const out = [
    `Operation: ${name}, ${rows} rows, memory budget ${o.memory}, program ${server.config.version} built with sql-profile`,
    "Times are for shares and plans only when this is a debug build.",
    `The operation took ${ms.toFixed(1)} ms as the client saw it.`,
    `${list.length} statements, ${(sum * 1000).toFixed(1)} ms in all, of which ${(planning * 1000).toFixed(1)} ms to parse and plan.`,
    "A statement that is prepared and then run has two lines: the first, with no rows scanned, is the preparing.",
    "Statements that ran in the 0.5 s after the reply are in the list too.",
    "",
    "In the order they ended:",
    "    #    time (ms)  rows scanned  statement",
    ...list.map((x, i) => `${String(i + 1).padStart(5)} ${ms3(x.query.total_time)} ${String(x.query.total_rows_scanned).padStart(15)}  ${oneLine(x.query.sql, 400)}`),
    "",
    `The slowest one, number ${list.indexOf(main) + 1}: ${(main.query.total_time * 1000).toFixed(3)} ms`,
    oneLine(main.query.sql, 3000),
    "",
    "Its plan. Operator times are added up over all threads, so they can be more than the time above:",
  ];
  for (const node of [main.operator].flat()) plan(node, 0, out);
  return out.join("\n") + "\n";
}

try {
  await server.start();
  console.log(`server ${server.config.version}, pid ${server.child.pid}`);
  const post = (id, file) => server.request("POST", `/api/workbooks/${id}/import?filename=orders${path.extname(file)}&table=${TABLE}`, { file });
  const create = async (name) => (await server.request("POST", "/api/workbooks", { body: { name } })).id;
  const spec = { table: TABLE, sort: [], filters: [], hidden: [] };
  const save = (id, format, to) => server.request("GET", `/api/workbooks/${id}/export?format=${format}&spec=${encodeURIComponent(JSON.stringify(spec))}`, { to });
  const data = await ensureData(path.resolve(o.data), rows, async (csv, parquet) => {
    const id = await create("source");
    await post(id, csv);
    await save(id, "parquet", parquet);
  });
  const id = await create("orders");
  await trace("import-parquet", () => post(id, data.parquet));
  const c = await Client.open(Number(o.port), id);
  const view = await c.call("open_view", { spec });
  const page = (row_start) => c.call("fetch", { view_id: view.view_id, row_start, row_count: 100 });
  await page(0);
  await trace("page-plain", () => page(rows / 2));
  await trace("edit-one-cell", () => c.call("edit", { view_id: view.view_id, edits: [{ row: rows / 2, column: "amount", value: "12.5" }] }));
  await trace("sort-amount", () => c.call("update_view", { view_id: view.view_id, spec: { ...spec, sort: [{ column: "amount", desc: true }] } }));
  await trace("page-after-sort", () => page(rows / 2));
  await trace("export-parquet", () => save(id, "parquet", path.join(dir, "x.parquet")));
  await trace("export-csv", () => save(id, "csv", path.join(dir, "x.csv")));
  c.close();
} finally {
  const pid = server.child?.pid;
  await server.stop();
  console.log(`server ${pid} stopped`);
  fs.rmSync(dir, { recursive: true, force: true });
}
process.exit(0);
