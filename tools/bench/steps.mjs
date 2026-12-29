#!/usr/bin/env node
// Times named steps against a server it starts itself, and records a checksum of what each
// step returned. One CSV row per run; compare.mjs compares two such files. See README.md.
//
//   node tools/bench/steps.mjs --bin FILE --rows N --port P --memory 1GB --out FILE
//        [--steps a,b,c] [--runs 3] [--label TEXT] [--formulas 1,100,1000] [--people 10]
//        [--seconds 30] [--data DIR]
//   node tools/bench/steps.mjs selftest --bin FILE [--port P]

import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { COLUMNS, REGIONS, TABLE, ensureData, fileSha, kinds } from "./data.mjs";
import { kindsStep } from "./kinds.mjs";
import { Client, MACHINE, Results, Server, cells, checksum, exactNumbers, median, now, readCsv, settle, sleep } from "./lib.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const WORK = path.join(HERE, ".work");

// ------------------------------------------------------------------ what steps share

const spec = (o = {}) => ({ table: TABLE, sort: [], filters: [], hidden: [], ...o });
const PAGE = 100;
/** The three places of a view that are read: its first, middle and last page. */
const places = (rows) => [["first", 0], ["middle", Math.floor(rows / 2)], ["last", Math.max(0, rows - PAGE)]];
const jsonOf = (reply) => reply.structuredContent ?? JSON.parse(reply.content[0].text);

class Bench {
  constructor(o) {
    this.o = o;
    fs.mkdirSync(WORK, { recursive: true });
    // A new folder for every run of the harness, deleted at the end.
    this.dir = fs.mkdtempSync(path.join(WORK, "run-"));
    this.server = new Server({ bin: o.bin, port: o.port, memory: o.memory, dataDir: path.join(this.dir, "data"), log: path.join(this.dir, "server.log") });
    this.workbook = null;
    this.checks = { exports: 0, export_ms: 0 }; // the untimed exports that check whole views
  }

  http(...a) {
    return this.server.request(...a);
  }

  connect(workbook = this.workbook) {
    return Client.open(this.o.port, workbook);
  }

  async create(name) {
    return (await this.http("POST", "/api/workbooks", { body: { name } })).id;
  }

  /** Deletes a workbook for good. */
  async remove(id) {
    await this.http("DELETE", `/api/workbooks/${id}`);
    await this.http("DELETE", `/api/trash/${id}`);
  }

  import(workbook, file, table = TABLE) {
    return this.http("POST", `/api/workbooks/${workbook}/import?filename=${table}${path.extname(file)}&table=${table}`, { file });
  }

  /** Writes a view of a Table to a file: its rows and columns, in the order of the view. */
  export(workbook, format, to, view = spec()) {
    return this.http("GET", `/api/workbooks/${workbook}/export?format=${format}&spec=${encodeURIComponent(JSON.stringify(view))}`, { to });
  }

  /**
   * Every row of a view in its order, as a hash of its CSV export; `orders` holds the first
   * column (order_id) of the rows of the first, middle and last page.
   */
  async wholeView(change = {}, workbook = this.workbook) {
    const file = path.join(this.dir, "view.csv");
    const t = now();
    await this.export(workbook, "csv", file, spec(change));
    const count = (await scan(file)).rows;
    const got = await scan(file, places(count).map(([, at]) => at));
    fs.rmSync(file);
    this.checks.exports++;
    this.checks.export_ms += Math.round(now() - t);
    return got;
  }

  async prepare() {
    await this.server.start();
    console.log(`server ${this.server.config.version}, pid ${this.server.child.pid}, folder ${this.dir}`);
    this.data = await ensureData(this.o.data, this.o.rows, async (csv, parquet) => {
      const id = await this.create("source");
      await this.import(id, csv);
      await this.export(id, "parquet", parquet);
      await this.remove(id);
    });
    console.log(`data: CSV sha256 ${this.data.csv_sha256.slice(0, 16)}, Parquet sha256 ${this.data.parquet_sha256.slice(0, 16)}`);
    const { rows, memory, runs, people, seconds, formulas, steps } = this.o;
    const harness = crypto.createHash("sha256");
    for (const f of ["steps.mjs", "kinds.mjs", "data.mjs", "lib.mjs"]) harness.update(fs.readFileSync(path.join(HERE, f)));
    const settings = {
      rows, memory, runs, people, seconds, formulas, steps, machine: MACHINE,
      csv_sha256: this.data.csv_sha256, parquet_sha256: this.data.parquet_sha256, kinds_sha256: kinds().sha256,
      harness_sha256: harness.digest("hex"), program_sha256: await fileSha(this.o.bin), version: this.server.config.version,
    };
    this.results = new Results(this.o.out, { rows, label: this.o.label, server: this.server, settings });
  }

  /** The workbook the steps work on: the last one imported, or a new one. */
  async ensureTable() {
    if (this.workbook) return;
    this.workbook = await this.create("orders");
    await this.import(this.workbook, this.data.parquet);
  }

  /**
   * A restarted server and one connection with the Table open and its first page read, as a
   * person has it. Every run starts here, so nothing the server kept from an earlier run
   * makes a later one look fast. (The operating system still has the files in memory.)
   * With `read` false the first page is left for the step to read.
   */
  async fresh(read = true) {
    await this.server.stop();
    const started = await this.server.start();
    const c = await this.connect();
    const view = await c.call("open_view", { spec: spec() });
    if (read) await this.page(c, view, 0);
    return { c, view, started };
  }

  async page(c, view, at, count = PAGE) {
    const b = await c.call("fetch", { view_id: view.view_id, row_start: at, row_count: count });
    if (b.truncated) throw new Error("the page was cut");
    if (!b.rows.length) throw new Error("the page is empty");
    return { ids: b.ids, rows: b.rows };
  }

  /**
   * The whole Table as a value: the row count, the columns and their types, a hash of every
   * row in the order of the Table, and the ids and cells of three pages. Records added by a
   * step get new ids each time, also after an undo, so an id past the imported rows counts
   * from the first added one.
   */
  async tableState(c, workbook = this.workbook) {
    const view = await c.call("open_view", { spec: spec() });
    const { rows } = this.o;
    const added = view.row_count > rows ? (await this.page(c, view, rows, 1)).ids[0] : 0;
    const pages = await this.pages(c, view);
    await c.call("close_view", { view_id: view.view_id });
    const whole = await this.wholeView({}, workbook);
    samePlaces(pages, whole, view.row_count);
    return {
      count: view.row_count,
      sha: whole.sha,
      columns: view.columns.map((x) => [x.name, x.sql_type]),
      pages: pages.map((p) => ({ ids: p.ids.map((id) => (id < rows ? id : `new ${id - added}`)), rows: p.rows })),
    };
  }

  /** The first, middle and last page of a view. */
  async pages(c, view) {
    const out = [];
    for (const [, at] of places(view.row_count)) out.push(await this.page(c, view, at));
    return out;
  }

  /** Takes back the caller's latest step, outside any timing. */
  async undo(c) {
    if (!(await c.call("step_undo"))) throw new Error("there was nothing to undo");
  }

  /** Runs `f` once per run, from 1. */
  async runs(f) {
    for (let r = 1; r <= this.o.runs; r++) await f(r);
  }
}

/**
 * Reads a CSV file of the big Table: a hash of every byte, the row count, and the first
 * column of the hundred rows from each place in `at`. No value of that Table has a line break.
 */
async function scan(file, at = []) {
  const sha = crypto.createHash("sha256");
  const orders = at.map(() => []);
  let row = -1; // the header
  let rest = Buffer.alloc(0);
  for await (const part of fs.createReadStream(file, { highWaterMark: 1 << 20 })) {
    sha.update(part);
    const text = rest.length ? Buffer.concat([rest, part]) : part;
    let start = 0;
    for (let end = text.indexOf(10); end >= 0; end = text.indexOf(10, start)) {
      at.forEach((from, i) => {
        if (row >= from && row < from + PAGE) orders[i].push(Number(text.subarray(start, text.indexOf(44, start)).toString()));
      });
      row++;
      start = end + 1;
    }
    rest = text.subarray(start);
  }
  if (rest.length) throw new Error("the file does not end with a line break");
  return { rows: row, sha: sha.digest("hex"), orders };
}

/** Pages read over the WebSocket must hold the same orders as the export of the same view. */
function samePlaces(pages, whole, count) {
  if (whole.rows !== count) throw new Error(`the view has ${count} rows, its export ${whole.rows}`);
  pages.forEach((p, i) => {
    if (checksum(p.rows.map((x) => x[0])) !== checksum(whole.orders[i])) throw new Error(`the ${places(count)[i][0]} page and the export of the view hold other rows`);
  });
}

// ------------------------------------------------------------------ the steps

/** About 5% of the rows. */
const RETURNED = [{ column: "status", op: "eq", value: "returned" }];

const STEPS = {
  import_csv: (b) => importFile(b, "import_csv", b.data.csv),
  import_parquet: (b) => importFile(b, "import_parquet", b.data.parquet),

  async pages(b) {
    await b.runs(async (r) => {
      const { c, view } = await b.fresh(false);
      for (const [name, at] of places(view.row_count)) await b.results.step(`fetch_plain_${name}`, r, () => b.page(c, view, at), checksum);
      c.close();
    });
  },

  async sorts(b) {
    await viewStep(b, "sort_amount", { sort: [{ column: "amount", desc: true }] });
    await viewStep(b, "sort_product_text", { sort: [{ column: "product", desc: false }] });
    await viewStep(b, "sort_note_text", { sort: [{ column: "note", desc: false }] });
  },

  async filters(b) {
    await viewStep(b, "filter_5pct", { filters: RETURNED });
    await viewStep(b, "filter_and_sort", { filters: RETURNED, sort: [{ column: "amount", desc: true }] });
  },

  async sql(b) {
    await b.runs(async (r) => {
      const { c } = await b.fresh();
      const sql = `SELECT region, date_trunc('month', ordered_at) AS month, count(*) AS n, sum(amount) AS total, min(amount) AS low, max(amount) AS high FROM ${TABLE} GROUP BY 1, 2 ORDER BY 1, 2`;
      await b.results.step("sql_region_month", r, () => c.call("query", { sql, limit: 1000 }), (o) => {
        if (o.truncated) throw new Error("the result was cut");
        return checksum([o.columns.map((x) => [x.name, x.sql_type]), o.rows]);
      }, (o) => ({ groups: o.rows.length }));
      c.close();
    });
  },

  async pivot(b) {
    const pivot = { source: { from: "table", table: TABLE }, rows: [{ column: "region" }], columns: [{ column: "status" }], values: [{ aggregate: "sum", column: "amount" }], filters: [], subtotals: false, total_row: true, total_column: true, slicers: false };
    await b.runs(async (r) => {
      const { c } = await b.fresh();
      const sheet = await c.call("sheet_create", { name: "pivots" });
      await b.results.step("pivot_region_status", r, () => c.call("pivot_create", { sheet: sheet.index, row: 0, column: 0, spec: pivot }), async () => {
        const { rows: shown, numbers } = await cells(c, sheet.index, 0, 15, 0, 8);
        // Eight regions, four statuses and the totals.
        if (shown.flat().filter((x) => x !== null).length < 9 * 5) throw new Error(`the pivot table is not filled: ${JSON.stringify(shown).slice(0, 200)}`);
        return checksum([shown, numbers]);
      });
      await c.call("sheet_delete", { sheet: sheet.index });
      c.close();
    });
  },

  async edit(b) {
    const row = Math.floor(b.o.rows / 2);
    await changeAndUndo(b, "edit_one_cell", (c, view) => c.call("edit", { view_id: view.view_id, edits: [{ row, column: "amount", value: "12.5" }] }));
  },

  async view_edits(b) {
    const byAmount = [{ column: "amount", desc: true }];
    // The largest amount in the Table is below 10,000: the row moves to the top.
    await editInView(b, "edit_in_sorted_view", { sort: byAmount }, { column: "amount", value: "99999.5" });
    // The row no longer passes the filter.
    await editInView(b, "edit_in_filtered_view", { filters: RETURNED }, { column: "status", value: "delivered" });
  },

  async insert(b) {
    const n = Math.min(1_000_000, Math.floor(b.o.rows / 100));
    const rest = COLUMNS.slice(1).join(", ");
    // Ordered, so that the new rows have one right order.
    const sql = `INSERT INTO ${TABLE} (order_id, ${rest}) SELECT order_id + ${b.o.rows}, ${rest} FROM ${TABLE} WHERE order_id <= ${n} ORDER BY order_id`;
    await changeAndUndo(b, "insert_1pct", (c) => c.call("sql_change", { sql }), n);
  },

  async delete(b) {
    await changeAndUndo(b, "delete_1pct", (c) => c.call("sql_change", { sql: `DELETE FROM ${TABLE} WHERE order_id % 100 = 1` }), -Math.ceil(b.o.rows / 100));
  },

  async export(b) {
    for (const format of ["parquet", "csv"]) {
      await b.runs(async (r) => {
        (await b.fresh()).c.close();
        const file = path.join(b.dir, `export.${format}`);
        let rows;
        await b.results.step(`export_${format}`, r, () => b.export(b.workbook, format, file), async () => {
          let text = file, columns = null;
          if (format === "parquet") {
            // Node cannot read Parquet by itself. The server reads the file back into a new
            // workbook and writes it as CSV; that text is what is hashed. CSV has no types, so
            // the columns of the new Table are hashed too.
            const id = await b.create("read back");
            await b.import(id, file);
            const c = await b.connect(id);
            columns = (await c.call("open_view", { spec: spec() })).columns.map((x) => [x.name, x.sql_type]);
            c.close();
            text = path.join(b.dir, "readback.csv");
            await b.export(id, "csv", text);
            await b.remove(id);
          }
          const whole = await scan(text);
          rows = whole.rows;
          if (rows !== b.o.rows) throw new Error(`the file has ${rows} rows, not ${b.o.rows}`);
          if (text !== file) fs.rmSync(text);
          return checksum([rows, whole.sha, columns]);
        }, () => ({ rows, bytes: fs.statSync(file).size }));
        fs.rmSync(file, { force: true });
      });
    }
  },

  async formulas(b) {
    for (const k of b.o.formulas) await b.runs((r) => formulaRun(b, k, r));
  },

  kinds: (b) => kindsStep(b),
  mcp: agentSteps,
  people: peopleStep,
  open: openStep,
};

/** Imports the file into a new workbook each run; the last one stays for the other steps. */
async function importFile(b, test, file) {
  await b.runs(async (r) => {
    if (b.workbook) await b.remove(b.workbook);
    b.workbook = null;
    await b.server.stop();
    await b.server.start();
    const id = await b.create("orders");
    await b.results.step(test, r, () => b.import(id, file), async () => {
      const c = await b.connect(id);
      const state = await b.tableState(c, id);
      c.close();
      if (state.count !== b.o.rows) throw new Error(`${state.count} rows were imported, not ${b.o.rows}`);
      return checksum(state);
    }, { source_bytes: fs.statSync(file).size });
    b.workbook = id;
  });
}

/**
 * A sort or filter, then its first, middle and last page, each timed by itself.
 *
 * Many rows have the same amount or product. That is not a free order: the engine promises
 * that ties keep the order of the Table (reads.rs, "Ties keep display order"), so the
 * checksum is strict and a change in the order of ties shows. It covers every row: the view is
 * exported afterwards, outside the timing, and the pages must be where the export has them.
 */
async function viewStep(b, test, change) {
  await b.runs(async (r) => {
    const { c, view } = await b.fresh();
    const m = await b.results.measure(test, r, () => c.call("update_view", { view_id: view.view_id, spec: spec(change) }));
    if (m.error) {
      await b.results.write(m);
      return c.close();
    }
    const rows = m.value.row_count;
    const pages = [];
    for (const [name, at] of places(rows)) pages.push(await b.results.step(`fetch_${test}_${name}`, r, () => b.page(c, view, at), checksum));
    let sum;
    try {
      if (pages.includes(undefined)) throw new Error("a page of the view failed");
      const whole = await b.wholeView(change);
      samePlaces(pages, whole, rows);
      sum = checksum([rows, whole.sha, pages.map((p) => p.ids)]);
    } catch (e) {
      m.error = `check: ${e.message}`;
    }
    await b.results.write(m, sum, { rows });
    c.close();
  });
}

/**
 * Changes a cell in the middle page of an open sorted or filtered view, so that the row
 * belongs somewhere else. The open view keeps its arrangement until it is sorted or filtered
 * again: that is how the product works, and the checksum holds its page as it is then. A view
 * opened after the change, its export, and both again after a restart must agree on every row.
 */
async function editInView(b, test, change, { column, value }) {
  await b.runs(async (r) => {
    let { c, view } = await b.fresh();
    const before = checksum(await b.tableState(c));
    view = await c.call("update_view", { view_id: view.view_id, spec: spec(change) });
    const middle = Math.floor(view.row_count / 2);
    const record = (await b.page(c, view, middle)).ids[0];
    const look = async () => {
      const again = await c.call("open_view", { spec: spec(change) });
      const pages = await b.pages(c, again);
      const whole = await b.wholeView(change);
      samePlaces(pages, whole, again.row_count);
      return { pages, whole, count: again.row_count };
    };
    const done = await b.results.step(test, r, () => c.call("edit", { view_id: view.view_id, edits: [{ row: 0, record, column, value }] }), async () => {
      const open = await b.page(c, view, middle);
      const { row_count } = await c.call("view_info", { view_id: view.view_id });
      const fresh = await look();
      if (change.sort && fresh.pages[0].ids[0] !== record) throw new Error("the changed row is not the first of a new sort");
      if (change.filters && fresh.count !== view.row_count - 1) throw new Error("the changed row is still in a new filter");
      c.close();
      ({ c } = await b.fresh());
      if (checksum(await look()) !== checksum(fresh)) throw new Error("the view is another one after a restart");
      return checksum([open, row_count, fresh]);
    });
    if (done) {
      await b.undo(c);
      if (checksum(await b.tableState(c)) !== before) throw new Error(`${test}: the undo did not bring the Table back`);
    }
    c.close();
  });
}

/** A change and its undo. After the undo the Table must be what it was before. */
async function changeAndUndo(b, test, change, difference = 0) {
  await b.runs(async (r) => {
    const { c, view } = await b.fresh();
    const before = checksum(await b.tableState(c));
    const done = await b.results.step(test, r, () => change(c, view), async () => {
      const state = await b.tableState(c);
      if (state.count !== b.o.rows + difference) throw new Error(`${state.count} rows, expected ${b.o.rows + difference}`);
      const sum = checksum(state);
      if (sum === before) throw new Error("nothing changed");
      return sum;
    });
    if (done) {
      await b.results.step(`${test}_undo`, r, () => b.undo(c), async () => {
        const after = checksum(await b.tableState(c));
        if (after !== before) throw new Error("the Table is not what it was before the change");
        return after;
      });
    }
    c.close();
  });
}

/**
 * `k` SUMIFS with three conditions on a new sheet: enter them, change a cell of the summed
 * column, change the input cell all of them read. Each is timed until every cell has its
 * value, and every value is checked against a query. The first read of the cells after the
 * change is a row of its own (`…_first_read`): a server that calculates when cells are read
 * would hide the work there. Then all of it is taken back.
 */
async function formulaRun(b, k, r) {
  const { c, view } = await b.fresh();
  const [from, to] = REGIONS;
  // Pairs that occur, so that few sums are empty also in a small table.
  const pairs = (await c.call("query", { sql: `SELECT product, quantity, min(order_id) FROM ${TABLE} WHERE region = '${from}' GROUP BY 1, 2 ORDER BY 2, 1 LIMIT ${k}`, limit: k })).rows;
  if (pairs.length !== k) throw new Error(`the Table is too small for ${k} formulas`);
  const sheet = (await c.call("sheet_create", { name: `sums${k}` })).index;
  const inputs = [{ row: 0, column: 4, value: from }];
  pairs.forEach(([product, quantity], i) => inputs.push({ row: i + 1, column: 0, value: product }, { row: i + 1, column: 1, value: String(quantity) }));
  await c.call("sheet_set", { sheet, inputs });
  const area = [sheet, 1, k, 2, 1];
  const check = (region) => async () => {
    const got = await cells(c, ...area);
    const right = new Map((await c.call("query", { sql: `SELECT product, quantity, sum(amount) FROM ${TABLE} WHERE region = '${region}' GROUP BY 1, 2`, limit: 10_000 })).rows.map(([p, q, sum]) => [`${p} ${q}`, Number(sum)]));
    exactNumbers(got, 1).forEach((n, i) => {
      const want = right.get(`${pairs[i][0]} ${pairs[i][1]}`) ?? 0;
      if (n !== want) throw new Error(`formula ${i + 1} shows ${got.rows[i][0]}, a query says ${want}`);
    });
    return checksum([got.rows, got.numbers]);
  };
  const timed = async (name, change, region) => {
    const done = await b.results.step(`sumifs${k}_${name}`, r, () => settle(c, area, change), check(region), (o) => ({ reply_ms: o.reply_ms, background: o.background, late: o.late }));
    // The values were read again and checked above; the first read may still show old ones.
    if (done) await b.results.write({ test: `sumifs${k}_${name}_first_read`, run: r, ms: done.first_read_ms, peak: 0 }, b.results.sum);
    return done;
  };
  const formulas = pairs.map((_, i) => ({ row: i + 1, column: 2, value: `=SUMIFS(${TABLE}[amount],${TABLE}[region],$E$1,${TABLE}[product],A${i + 2},${TABLE}[quantity],B${i + 2})` }));
  await timed("enter", () => c.call("sheet_set", { sheet, inputs: formulas }), from);
  // The first order the first formula adds up.
  const row = Number(pairs[0][2]) - 1;
  const edited = await timed("table_cell_edit", () => c.call("edit", { view_id: view.view_id, edits: [{ row, column: "amount", value: "1000000" }] }), from);
  if (edited) await settle(c, area, () => b.undo(c));
  await timed("shared_input_edit", () => c.call("sheet_set", { sheet, inputs: [{ row: 0, column: 4, value: to }] }), to);
  await c.call("sheet_delete", { sheet });
  c.close();
}

/** One MCP connection of an agent, made through the server's own interface. */
async function agent(b, name) {
  const { secret } = await b.http("POST", "/api/agents", { body: { name, days: 1 } });
  let id = 0;
  const rpc = (method, params) => b.http("POST", "/mcp", { headers: { authorization: `Bearer ${secret}`, accept: "application/json, text/event-stream" }, body: { jsonrpc: "2.0", id: ++id, method, params } });
  await rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "bench", version: "1" } });
  return async (tool, params) => {
    const o = await rpc("tools/call", { name: tool, arguments: params });
    if (o.error || o.result.isError) throw new Error(JSON.stringify(o.error ?? o.result.content).slice(0, 600));
    return jsonOf(o.result);
  };
}

const operation = () => crypto.randomUUID();

async function agentSteps(b) {
  let { c, view } = await b.fresh();
  const tool = await agent(b, "bench");
  const workbook = b.workbook;
  const home = (await c.call("sheets")).find((s) => s.tables?.length).name; // the sheet the Table is on
  const notes = await c.call("sheet_create", { name: "notes" });
  // An undone write leaves the used range of an empty sheet larger, which describe_workbook
  // shows. With a cell below and to the right, the range is the same in every run.
  await c.call("sheet_set", { sheet: notes.index, inputs: [{ row: 1, column: 1, value: "kept" }] });
  const mustBe = (o, status) => {
    if (o.status !== status) throw new Error(`status ${o.status}, not ${status}: ${JSON.stringify(o).slice(0, 300)}`);
  };
  await b.runs(async (r) => {
    c.close();
    ({ c, view } = await b.fresh());
    await b.results.step("mcp_describe_workbook", r, () => tool("describe_workbook", { workbook }), (o) => checksum(described(o)));
    await b.results.step("mcp_run_query", r, () => tool("run_query", { workbook, sql: `SELECT region, status, count(*) AS n, sum(amount) AS total FROM ${TABLE} GROUP BY 1, 2 ORDER BY 1, 2`, wait_seconds: 60 }), (o) => {
      if (o.rows?.length !== 32) throw new Error(`no complete result: ${JSON.stringify(o).slice(0, 300)}`);
      return checksum([o.columns, o.rows]);
    });
    // Both writes are taken back, so the next run does the same work.
    const wrote = await b.results.step("mcp_write_sheet_cell", r, () => tool("write_cells", { workbook, sheet: notes.name, start: "A1", values: [[7]], label: "bench: a cell", operation_id: operation() }), async (o) => {
      mustBe(o, "applied");
      return checksum((await cells(c, notes.index, 0, 1, 0, 1)).rows);
    });
    if (wrote) await b.undo(c);
    const typed = await b.results.step("mcp_write_table_cell", r, () => tool("write_cells", { workbook, sheet: home, start: "F12", values: [[77]], label: "bench: a Table cell", operation_id: operation() }), async (o) => {
      mustBe(o, "applied");
      const p = await b.page(c, view, 0);
      if (p.rows.filter((x) => x[5] === 77).length !== 1) throw new Error("the cell was not written");
      return checksum(p);
    });
    if (typed) await b.undo(c);
    await b.results.step("mcp_delete_rows_waits", r, () => tool("delete_rows", { workbook, table: TABLE, rows: "100:109", label: "bench: a delete", operation_id: operation() }), async (o) => {
      mustBe(o, "waiting");
      const { row_count } = await c.call("view_info", { view_id: view.view_id });
      return checksum([o.status, o.reason, row_count, await b.page(c, view, 50)]);
    });
  });
  await c.call("sheet_delete", { sheet: notes.index });
  c.close();
}

/** The parts of describe_workbook that say something about the data, without ids and times. */
function described(o) {
  const drop = new Set(["id", "workbook", "revision", "data_rev", "updated_ms", "created_ms", "handle", "receipt"]);
  const clean = (v) => (Array.isArray(v) ? v.map(clean) : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).filter(([k]) => !drop.has(k)).map(([k, x]) => [k, clean(x)])) : v);
  return clean(o);
}

/** Numbers from 0 up to 1, the same for every person and run. */
function numbers(seed) {
  let s = (seed * 2654435761) >>> 0;
  return () => ((s = (Math.imul(s ^ (s >>> 15), 2246822519) + 0x9e3779b9) >>> 0) >>> 8) / 2 ** 24;
}

/**
 * Several people at once. Each reads a page at a random place every 0.25 to 1.75 s and
 * changes a cell after every tenth page.
 *
 * How many pages fit into the time depends on speed, so the checksum covers the first ten
 * pages of each person, whose places are fixed (pages not reached are read afterwards), and
 * whether every other page and every edit was right. Edits go to the first rows of the Table,
 * one row for each person, and pages are read below them.
 */
async function peopleStep(b) {
  const { people, seconds, rows } = b.o;
  await b.runs(async (r) => {
    (await b.fresh()).c.close();
    const times = { fetch: [], edit: [] };
    const errors = [];
    const done = await Promise.all(Array.from({ length: people }, async (_, who) => ({ who, c: await b.connect(), next: numbers(who + 1), pages: [], wrote: null })));
    for (const p of done) p.view = await p.c.call("open_view", { spec: spec() });
    const first = await b.page(done[0].c, done[0].view, 0, Math.max(people, 1));
    const read = async (p) => {
      const at = people + Math.floor(p.next() * (rows - PAGE - people));
      const t = now();
      const got = await b.page(p.c, p.view, at);
      const ms = now() - t;
      // Row n of the Table holds order n + 1.
      if (got.rows.length !== PAGE || got.rows.some((x, i) => x[0] !== at + i + 1)) throw new Error(`the page at ${at} is wrong`);
      if (p.pages.length < 10) p.pages.push(checksum(got));
      return ms;
    };
    const until = now() + seconds * 1000;
    b.server.peak = 0;
    await Promise.all(done.map(async (p) => {
      // Waiting times come from their own numbers: they must not move the places read.
      const pause = numbers(1000 + p.who);
      for (let i = 1; ; i++) {
        await sleep(250 + pause() * 1500);
        if (now() >= until) break;
        try {
          times.fetch.push(await read(p));
          if (i % 10 === 0) {
            const value = 100 + i;
            const t = now();
            await p.c.call("edit", { view_id: p.view.view_id, edits: [{ row: 0, record: first.ids[p.who], column: "quantity", value: String(value) }] });
            times.edit.push(now() - t);
            p.wrote = value;
          }
        } catch (e) {
          errors.push(e.message);
          if (p.c.ws.readyState !== WebSocket.OPEN) break;
        }
      }
    }));
    const peak = b.server.peak;
    let sum;
    try {
      if (errors.length) throw new Error(`${errors.length} errors, the first: ${errors[0]}`);
      for (const p of done) while (p.pages.length < 10) await read(p);
      const last = await b.page(done[0].c, done[0].view, 0, people);
      for (const p of done) {
        const want = p.wrote ?? first.rows[p.who][5];
        if (last.rows[p.who][5] !== want) throw new Error(`person ${p.who} wrote ${want}, the Table has ${last.rows[p.who][5]}`);
      }
      // What people wrote depends on how far they got, so it is put back before the last look.
      const edits = done.map((p) => ({ row: 0, record: first.ids[p.who], column: "quantity", value: String(first.rows[p.who][5]) }));
      await done[0].c.call("edit", { view_id: done[0].view.view_id, edits });
      sum = checksum([done.map((p) => p.pages), await b.tableState(done[0].c)]);
    } catch (e) {
      errors.unshift(e.message);
    }
    for (const kind of ["fetch", "edit"]) {
      const sorted = times[kind].sort((x, y) => x - y);
      const p95 = sorted[Math.ceil(sorted.length * 0.95) - 1];
      for (const [name, ms] of [["median", sorted.length ? median(sorted) : 0], ["p95", p95 ?? 0]]) {
        // Without a time there is nothing to compare: a run too short for one edit says so.
        const error = errors[0] ?? (sorted.length ? undefined : `no ${kind} in ${seconds} s`);
        await b.results.write({ test: `people${people}_paced_${kind}_${name}`, run: r, ms, error, peak }, sum, { count: sorted.length });
      }
    }
    done.forEach((p) => p.c.close());
  });
}

/**
 * The first time a workbook opens after the server started, when agents have worked in it:
 * what the browser asks for first, and then the list of the agents' work.
 */
async function openStep(b) {
  const { c } = await b.fresh();
  const tool = await agent(b, "bench open");
  const sheet = await c.call("sheet_create", { name: "log" });
  for (let i = 1; i <= 20; i++) {
    const o = await tool("write_cells", { workbook: b.workbook, sheet: sheet.name, start: `A${i}`, values: [[i]], label: `bench: line ${i}`, operation_id: operation() });
    if (o.status !== "applied") throw new Error(`the agent's write did not apply: ${JSON.stringify(o).slice(0, 300)}`);
  }
  for (const rows of ["200:209", "300:309"]) await tool("delete_rows", { workbook: b.workbook, table: TABLE, rows, label: "bench: a delete", operation_id: operation() });
  c.close();
  await b.runs(async (r) => {
    await b.server.stop();
    const starting = await b.results.measure("server_start", r, () => b.server.start());
    await b.results.write(starting);
    let client;
    await b.results.step("open_after_restart", r, async () => {
      client = await b.connect();
      const sheets = await client.call("sheets");
      const view = await client.call("open_view", { spec: spec() });
      return { sheets, view, page: await b.page(client, view, 0) };
    }, (o) => checksum([o.sheets.map((s) => s.name), o.view.row_count, o.view.columns.map((x) => [x.name, x.sql_type]), o.page]));
    await b.results.step("open_after_restart_agent_feed", r, () => client.call("agent_feed"), (o) => {
      if (!o.steps.length || !o.waiting.length) throw new Error("the list of the agents' work is empty");
      return checksum([o.steps.map((s) => [s.label, s.summary, s.undone]), o.waiting.map((w) => [w.title, w.reason, w.tables])]);
    }, (o) => ({ steps: o.steps.length, waiting: o.waiting.length }));
    client?.close();
  });
}

// ------------------------------------------------------------------ the program

const DEFAULTS = { rows: 2_000_000, port: 7931, memory: "1GB", runs: 3, label: "", formulas: "1,100,1000", people: 10, seconds: 30, steps: Object.keys(STEPS).join(",") };

function options(argv) {
  const o = { ...DEFAULTS };
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i].replace(/^--/, "");
    if (!argv[i].startsWith("--") || argv[i + 1] === undefined || !(name in DEFAULTS || ["bin", "out", "data"].includes(name))) usage(`unknown or incomplete option ${argv[i]}`);
    o[name] = argv[i + 1];
  }
  if (!o.bin) usage("--bin is needed");
  for (const n of ["rows", "port", "runs", "people", "seconds"]) if (!((o[n] = Number(o[n])) > 0)) usage(`--${n} takes a number above 0`);
  if (o.rows < 10_000) usage("--rows is at least 10000");
  o.bin = path.resolve(o.bin);
  o.data = path.resolve(o.data ?? path.join(WORK, "data"));
  o.formulas = String(o.formulas).split(",").map(Number);
  o.steps = o.steps.split(",");
  for (const s of o.steps) if (!STEPS[s]) usage(`unknown step ${s}`);
  return o;
}

function usage(problem) {
  console.error(`${problem}\n\nnode tools/bench/steps.mjs --bin FILE --out FILE [--rows N] [--port P] [--memory SIZE] [--steps a,b,c] [--runs N] [--label TEXT]\n     [--formulas 1,100,1000] [--people 10] [--seconds 30] [--data DIR]\nnode tools/bench/steps.mjs selftest --bin FILE [--port P]\nsteps: ${Object.keys(STEPS).join(" ")}`);
  process.exit(2);
}

async function main(o) {
  if (!o.out) usage("--out is needed");
  if (fs.existsSync(o.out)) usage(`${o.out} exists; every run of the harness needs a new file`);
  const b = new Bench(o);
  const stop = () => void b.server.stop().catch((e) => console.error(e.message)).finally(() => process.exit(130));
  process.once("SIGINT", stop);
  process.once("SIGTERM", stop);
  let failed = 1;
  try {
    await b.prepare();
    for (const name of o.steps) {
      console.log(`== ${name}`);
      try {
        if (!name.startsWith("import_")) await b.ensureTable();
        await STEPS[name](b);
      } catch (e) {
        // What went wrong outside a timed run is a result too; the next steps still run.
        await b.results.write({ test: `${name}_stopped`, run: 1, ms: 0, error: e.stack ?? e.message, peak: 0 });
      }
    }
    await b.server.stop(); // fails when the server has gone by itself
    b.results.mark("_end", { failed: b.results.failed, checks: b.checks });
    failed = b.results.failed;
  } finally {
    await b.server.stop().catch((e) => console.error(e.message));
    const pids = `${b.server.log}.pids`;
    if (fs.existsSync(pids)) {
      const lines = fs.readFileSync(pids, "utf8").trim().split("\n");
      console.log(`servers: ${lines.filter((l) => l.includes(" started ")).length} started, ${lines.filter((l) => l.includes(" stopped ")).length} stopped (${lines.map((l) => l.split(" ")).filter((l) => l[1] === "started").map((l) => l[2]).join(" ")})`);
    }
    if (failed) console.log(`${failed} failed; the server's log is kept: ${b.server.log}`);
    fs.rmSync(failed ? b.server.dataDir : b.dir, { recursive: true, force: true });
  }
  return failed ? 1 : 0;
}

/** The program must not measure a server it did not start, nor go on without its own. */
async function selftestServer(o, dir, must) {
  const make = (name, bin) => new Server({ bin, port: o.port, memory: o.memory, dataDir: path.join(dir, name), log: path.join(dir, `${name}.log`) });
  const problem = (p) => p.then(() => "no error", (e) => e.message);
  const other = http.createServer((_, res) => res.end("{}"));
  const listen = () => new Promise((ok) => other.listen(o.port, "127.0.0.1", ok));
  const close = () => new Promise((ok) => (other.close(ok), other.closeAllConnections()));

  await listen();
  const busy = make("busy", o.bin);
  const refused = await problem(busy.start());
  must(/in use by another program/.test(refused) && !busy.child, "a port in use is refused before the start", refused);
  await close();

  // Stands for a program that is still opening its data while another one takes the port.
  const slow = path.join(dir, "slow.sh");
  fs.writeFileSync(slow, "#!/bin/sh\nexec sleep 60\n", { mode: 0o755 });
  const waiting = make("waiting", slow);
  const starting = problem(waiting.start());
  await sleep(300);
  await listen();
  const foreign = await starting;
  await close();
  await waiting.stop();
  must(/does not show it listening/.test(foreign), "an answer from another program is refused", foreign);

  const gone = make("gone", o.bin);
  await gone.start();
  const exited = new Promise((ok) => gone.child.once("exit", ok));
  gone.child.kill("SIGTERM");
  await exited;
  const stopped = await problem(gone.stop());
  must(/had already exited/.test(stopped), "a server that exited by itself is noticed", stopped);
}

/**
 * Checks the harness itself: a tiny Table through every step, twice. Both files must have
 * equal checksums, and compare.mjs must refuse files that were spoiled in different ways.
 */
async function selftest(o) {
  const dir = fs.mkdtempSync(path.join((fs.mkdirSync(WORK, { recursive: true }), WORK), "selftest-"));
  const node = (...a) => spawnSync(process.execPath, a, { stdio: ["ignore", "pipe", "pipe"], encoding: "utf8" });
  const compare = (...a) => node(path.join(HERE, "compare.mjs"), ...a);
  const must = (ok, what, detail = "") => {
    console.log(`${ok ? "ok" : "NOT OK"}  ${what}`);
    if (ok) return;
    if (detail) console.log(detail);
    process.exit(1);
  };
  await selftestServer(o, dir, must);
  const files = ["one", "two"].map((n) => path.join(dir, `${n}.csv`));
  const steps = (out) => node(fileURLToPath(import.meta.url), "--bin", o.bin, "--port", String(o.port), "--memory", o.memory, "--rows", "10000", "--runs", "2", "--people", "3", "--seconds", "20", "--label", "selftest", "--data", path.join(dir, "data"), "--out", out);
  for (const out of files) {
    const p = steps(out);
    must(p.status === 0, `every step ran (${path.basename(out)})`, p.stdout + p.stderr);
  }
  const again = steps(files[0]);
  must(again.status === 2 && /exists/.test(again.stderr), "a result file that exists is refused", again.stderr);
  const same = compare(...files, "--slower", "1000000");
  console.log(same.stdout);
  must(same.status === 0, "two runs give equal checksums");

  const text = fs.readFileSync(files[0], "utf8");
  const lines = text.split("\n");
  const sum = JSON.parse(readCsv(files[0]).find((x) => x.test === "sort_amount").extra).checksum;
  /** Changes the lines of one step; `f` gets a line and its number among them. */
  const step = (name, f) => {
    let n = 0;
    return lines.map((l) => (l.includes(`,${name},`) ? f(l, n++) : l)).filter((l) => l !== null).join("\n");
  };
  const noSum = (l) => l.replace(/""checksum"":""[0-9a-f]+"",?/, "");
  const spoil = (what, changed, says, before = text) => {
    const [a, b] = ["before", "after"].map((n) => path.join(dir, `spoiled-${n}.csv`));
    fs.writeFileSync(a, before);
    fs.writeFileSync(b, changed);
    const p = compare(a, b);
    must(changed !== text && p.status === 1 && says.test(p.stdout) && !p.stdout.includes("every checksum is equal"), what, p.stdout);
  };
  must(compare(files[0], files[0]).status === 0, "a file equals itself");
  spoil("a changed result is noticed", text.replaceAll(sum, "0000000000000000"), /sort_amount: DIFFERENT/);
  spoil("a step that got 30% slower is noticed", text.replace(/^(.*,export_csv,\d+,)([\d.]+)/gm, (_, a, v) => a + (v * 1.3).toFixed(2)), /export_csv: 30% slower/);
  spoil("a missing step is noticed", step("export_csv", () => null), /export_csv: MISSING/);
  spoil("a failed row is noticed", step("export_csv", (l, n) => (n ? l : l.replace(/(,export_csv,1,[\d.]+,)1,,/, "$10,it broke,"))), /export_csv: FAILED runs: 0 before, 1 after/);
  spoil("another number of runs is noticed", step("export_csv", (l, n) => (n ? null : l)), /export_csv: RUNS: 2 before, 1 after/);
  spoil("too few runs in both files are noticed", step("export_csv", (l, n) => (n ? null : l)), /export_csv: RUNS: 1 before, 1 after/, step("export_csv", (l, n) => (n ? null : l)));
  spoil("a missing checksum is noticed", step("export_csv", noSum), /export_csv: NO CHECKSUM/);
  spoil("a checksum missing in both files is noticed", step("export_csv", noSum), /export_csv: NO CHECKSUM/, step("export_csv", noSum));
  spoil("other settings are noticed", text.replace(/(""memory"":"")/, "$1other "), /other settings: memory/);
  spoil("other data is noticed", text.replace(/(""csv_sha256"":"")..../, "$1zzzz"), /other settings: csv_sha256/);
  spoil("a run that did not end is noticed", step("_end", () => null), /did not get to the end/);
  fs.rmSync(dir, { recursive: true, force: true });
  console.log("selftest passed");
  return 0;
}

const argv = process.argv.slice(2);
const code = argv[0] === "selftest" ? await selftest(options(argv.slice(1))) : await main(options(argv));
process.exit(code);
