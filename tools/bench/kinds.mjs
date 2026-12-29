// The checked but untimed steps over the small Table with difficult values (data.mjs,
// `kinds`). Expected rows are worked out here, in JavaScript, from the generated values: a
// result must not only be the same before and after a change, it must be right.
//
// Everything is compared exactly, except sums and averages of numbers that a DOUBLE does not
// hold exactly. Their last digits depend on the order of adding, which is free. They may be
// off by TOLERANCE times the sum of the absolute values.

import fs from "node:fs";
import path from "node:path";
import { KINDS, kinds } from "./data.mjs";
import { cells, checksum, exactNumbers, readCsv, settle } from "./lib.mjs";

const NAME = "kinds";
const COLUMNS = Object.keys(KINDS);
const TOLERANCE = 1e-12;
const EMPTY_TEXT_KEY = 17; // this row's label is text of no characters, not an empty cell
const view = (o = {}) => ({ table: NAME, sort: [], filters: [], hidden: [], ...o });
const col = (name) => COLUMNS.indexOf(name);

/** How a value of a column is ordered. */
const ORDER = {
  key: Number, num: Number, big: BigInt, dec: (v) => Math.round(Number(v) * 100),
  grp: Buffer.from, label: Buffer.from, day: String, at: String, flag: Number,
};

/** What the engine must do: by the bytes of text, empty cells last both ways, ties in Table order. */
function sorted(rows, sort) {
  const compare = (a, b) => (Buffer.isBuffer(a) ? Buffer.compare(a, b) : a < b ? -1 : a > b ? 1 : 0);
  return [...rows].sort((x, y) => {
    for (const { column, desc } of sort) {
      const [a, b] = [x.row[col(column)], y.row[col(column)]];
      if (a === null || b === null) {
        if (a !== b) return a === null ? 1 : -1;
        continue;
      }
      const c = compare(ORDER[column](a), ORDER[column](b));
      if (c) return desc ? -c : c;
    }
    return 0; // a stable sort keeps the order of the Table
  });
}

const FILTERS = [
  ["grp_eq", { column: "grp", op: "eq", value: "A" }, (v) => v === "A"],
  ["grp_neq", { column: "grp", op: "neq", value: "A" }, (v) => v !== "A"],
  ["grp_in_with_empty", { column: "grp", op: "in", value: ["é", null] }, (v) => v === "é" || v === null],
  ["label_empty", { column: "label", op: "is_empty", value: null }, (v) => v === null || v === ""],
  ["label_not_empty", { column: "label", op: "not_empty", value: null }, (v) => v !== null && v !== ""],
  ["label_comma", { column: "label", op: "contains", value: "," }, (v) => v !== null && v.includes(",")],
  ["label_quote", { column: "label", op: "contains", value: '"' }, (v) => v !== null && v.includes('"')],
  ["label_accent", { column: "label", op: "starts_with", value: "ÉLAN" }, (v) => v !== null && v.toLowerCase().startsWith("élan")],
  ["num_negative", { column: "num", op: "lt", value: 0 }, (v) => v !== null && v < 0],
  ["dec_gte", { column: "dec", op: "gte", value: "10.10" }, (v) => v !== null && Number(v) >= 10.1],
  ["day_after", { column: "day", op: "gt", value: "2023-06-15" }, (v) => v !== null && v > "2023-06-15"],
  ["flag_true", { column: "flag", op: "eq", value: true }, (v) => v === true],
];

/** Every row of an open view, with its record ids. */
async function readAll(c, view_id) {
  const { row_count, columns } = await c.call("view_info", { view_id });
  const rows = [];
  while (rows.length < row_count) {
    const b = await c.call("fetch", { view_id, row_start: rows.length, row_count: 1000 });
    if (!b.rows.length) throw new Error(`the view stops at row ${rows.length} of ${row_count}`);
    b.rows.forEach((row, i) => rows.push({ id: b.ids[i], row }));
  }
  return { rows, columns: columns.map((x) => [x.name, x.sql_type]) };
}

/** Fails at the first row that is not what it must be. */
function same(got, want, what) {
  if (got.length !== want.length) throw new Error(`${what}: ${got.length} rows, expected ${want.length}`);
  for (let i = 0; i < got.length; i++) {
    const [a, b] = [JSON.stringify(got[i]), JSON.stringify(want[i])];
    if (a !== b) throw new Error(`${what}: row ${i} is ${a.slice(0, 250)}, expected ${b.slice(0, 250)}`);
  }
}

export async function kindsStep(b) {
  await b.runs((r) => run(b, r));
}

async function run(b, r) {
  (await b.fresh()).c.close(); // a restarted server
  const made = kinds();
  const file = path.join(b.dir, "kinds_csv.csv");
  fs.writeFileSync(file, made.csv);
  const id = await b.create("kinds");
  let c, all, columns;

  /** One checked result: `f` returns what the checksum is made of, or throws. */
  const check = async (name, f) => {
    let sum, error;
    try {
      sum = checksum(await f());
    } catch (e) {
      error = e.message;
    }
    await b.results.write({ test: `kinds_${name}`, run: r, ms: 0, error, peak: 0 }, sum, { untimed: true });
    return !error;
  };
  /** A view opened now holds `want`, and so does its CSV export, in the same order. */
  const holds = async (spec, want) => {
    const v = await c.call("open_view", { spec: view(spec) });
    const got = await readAll(c, v.view_id);
    await c.call("close_view", { view_id: v.view_id });
    same(got.rows, want, "the view");
    const out = path.join(b.dir, "kinds.csv");
    await b.export(id, "csv", out, view(spec));
    const text = fs.readFileSync(out, "utf8");
    same(readCsv(out).map((x) => Number(x.key)), want.map((x) => x.row[0]), "the CSV export");
    fs.rmSync(out);
    return [got, text];
  };
  const undo = async () => {
    await b.undo(c);
    return holds({}, all);
  };

  try {
    const imported = await check("import_csv", async () => {
      await b.import(id, file, "kinds_csv");
      c = await b.connect(id);
      // The import reads decimals as DOUBLE; a query gives the column its type.
      const picked = COLUMNS.map((n) => (n === "dec" ? `CAST("dec" AS ${KINDS.dec}) AS "dec"` : n === "label" ? `CASE WHEN "key" = ${EMPTY_TEXT_KEY} THEN '' ELSE "label" END AS "label"` : `"${n}"`));
      await c.call("create_table_from_query", { name: NAME, sql: `SELECT ${picked.join(", ")} FROM kinds_csv` });
      const v = await c.call("open_view", { spec: view() });
      const got = await readAll(c, v.view_id);
      const want = made.rows.map((row) => (row[0] === EMPTY_TEXT_KEY ? row.with(col("label"), "") : row));
      same(got.columns, Object.entries(KINDS), "the columns");
      same(got.rows.map((x) => x.row), want, "the Table");
      ({ rows: all, columns } = got);
      return [got, await holds({}, all)];
    });
    if (!imported) return;

    // A sort by each kind of column, both ways, and by two columns with many equal values.
    for (const column of COLUMNS) {
      for (const desc of [false, true]) {
        const sort = [{ column, desc }];
        await check(`sort_${column}_${desc ? "down" : "up"}`, () => holds({ sort }, sorted(all, sort)));
      }
    }
    const two = [{ column: "grp", desc: true }, { column: "flag", desc: false }];
    await check("sort_grp_flag", () => holds({ sort: two }, sorted(all, two)));

    for (const [name, filter, keep] of FILTERS) {
      const want = all.filter((x) => keep(x.row[col(filter.column)]));
      await check(`filter_${name}`, () => {
        if (!want.length) throw new Error("the test data has no such row");
        return holds({ filters: [filter] }, want);
      });
    }
    const negative = FILTERS.find(([n]) => n === "num_negative");
    await check("filter_and_sort", () => holds({ filters: [negative[1]], sort: two }, sorted(all.filter((x) => negative[2](x.row[col("num")])), two)));

    // Both formats, read back into a new Table. Parquet keeps types, empty cells and text of no
    // characters; CSV has no types, so only its Table as it comes back goes into the checksum.
    for (const format of ["parquet", "csv"]) {
      await check(`export_${format}`, async () => {
        const out = path.join(b.dir, `kinds.${format}`);
        await b.export(id, format, out, view());
        const other = await b.create("kinds read back");
        await b.import(other, out, NAME);
        const back = await b.connect(other);
        const got = await readAll(back, (await back.call("open_view", { spec: view() })).view_id);
        back.close();
        await b.remove(other);
        fs.rmSync(out);
        same(got.rows.map((x) => x.row[0]), all.map((x) => x.row[0]), "the order");
        if (format === "parquet") {
          same(got.columns, columns, "the columns");
          same(got.rows.map((x) => x.row), all.map((x) => x.row), "the values");
        }
        return got;
      });
    }

    // One cell of each kind, and its undo, in the plain view.
    const plain = await c.call("open_view", { spec: view() });
    const at = Math.floor(all.length / 2);
    const changed = (record, column, value) => all.map((x) => (x.id === record ? { ...x, row: x.row.with(col(column), value) } : x));
    const edit = (view_id, record, column, value) => c.call("edit", { view_id, edits: [{ row: 0, record, column, value: value === null ? null : String(value) }] });
    const full = all.slice(at).find((x) => !x.row.includes(null)); // every cell has a value
    for (const [name, column, value] of [["num_to_empty", "num", null], ["num", "num", -0.07], ["big", "big", "-1152921504606846977"], ["dec", "dec", "0.30"], ["label", "label", 'é, "two"\nlines'], ["day", "day", "1999-12-31"], ["at", "at", "1999-12-31 23:59:58"], ["flag", "flag", !full.row[col("flag")]]]) {
      const done = await check(`edit_${name}`, async () => {
        await edit(plain.view_id, full.id, column, value);
        return holds({}, changed(full.id, column, value));
      });
      if (done) await check(`edit_${name}_undo`, undo);
    }

    // The same with a sorted and a filtered view open. The open view keeps its arrangement
    // until it is sorted or filtered again; it must show the new value in the old place.
    const down = [{ column: "num", desc: true }];
    const inA = FILTERS[0];
    for (const [name, spec, column, value, order] of [
      ["edit_in_sorted_view", { sort: down }, "num", 99999.25, (rows) => sorted(rows, down)],
      ["edit_in_sorted_view_to_empty", { sort: down }, "num", null, (rows) => sorted(rows, down)],
      ["edit_in_filtered_view", { filters: [inA[1]] }, "grp", "zz", (rows) => rows.filter((x) => inA[2](x.row[col("grp")]))],
    ]) {
      const v = await c.call("open_view", { spec: view(spec) });
      const arranged = order(all);
      const { id: record } = arranged[Math.floor(arranged.length / 3)];
      const done = await check(name, async () => {
        same((await readAll(c, v.view_id)).rows, arranged, "the view before the change");
        await edit(v.view_id, record, column, value);
        const rows = changed(record, column, value);
        const open = (await readAll(c, v.view_id)).rows;
        same(open, arranged.map((x) => rows.find((y) => y.id === x.id)), "the open view");
        const want = order(rows);
        if (JSON.stringify(want.map((x) => x.id)) === JSON.stringify(arranged.map((x) => x.id))) throw new Error("the change does not move the row");
        return [open, await holds(spec, want)];
      });
      if (done) await check(`${name}_undo`, async () => [await undo(), await holds(spec, arranged)]);
      await c.call("close_view", { view_id: v.view_id });
    }

    await formulas(b, { c, all, check, changed, edit, plain, record: full.id });
  } finally {
    c?.close();
    fs.rmSync(file, { force: true });
  }
  await b.remove(id);
}

/** What each formula must show, worked out from the rows. */
function results(rows) {
  const of = (name, keep = () => true) => rows.filter(keep).map((x) => x.row[col(name)]).filter((v) => v !== null).map(Number);
  const sum = (v) => v.reduce((s, x) => s + x, 0);
  const size = (v) => v.reduce((s, x) => s + Math.abs(x), 0);
  const inB = (x) => x.row[col("grp")] === "b";
  const num = of("num"), numB = of("num", inB), dec = of("dec");
  return [
    // [formula, value, how far off it may be]
    [`=SUM(${NAME}[num])`, sum(num), size(num) * TOLERANCE],
    [`=SUMIFS(${NAME}[num],${NAME}[grp],"b")`, sum(numB), size(numB) * TOLERANCE],
    [`=SUMIFS(${NAME}[num],${NAME}[num],"<0")`, sum(num.filter((x) => x < 0)), size(num) * TOLERANCE],
    [`=AVERAGE(${NAME}[num])`, sum(num) / num.length, (size(num) / num.length) * TOLERANCE],
    [`=SUM(${NAME}[dec])`, sum(dec), size(dec) * TOLERANCE],
    [`=COUNT(${NAME}[num])`, num.length, 0],
    [`=COUNTIFS(${NAME}[grp],"b",${NAME}[num],"<0")`, numB.filter((x) => x < 0).length, 0],
    [`=MIN(${NAME}[num])`, Math.min(...num), 0],
    [`=MAX(${NAME}[num])`, Math.max(...num), 0],
  ];
}

async function formulas(b, { c, all, check, changed, edit, plain, record }) {
  const sheet = (await c.call("sheet_create", { name: "sums" })).index;
  const list = results(all);
  const area = [sheet, 0, list.length, 0, 1];
  const compare = async (rows) => {
    const got = exactNumbers(await cells(c, ...area), 0);
    const near = (n, want, off, what) => {
      if (!(Math.abs(n - want) <= off)) throw new Error(`${what} shows ${n}, expected ${want}${off ? ` (${off} off at most)` : ""}`);
      return off ? [want, "within the tolerance"] : n;
    };
    const shown = results(rows).map(([formula, want, off], i) => near(got[i], want, off, formula));
    const q = await c.call("query", { sql: `SELECT sum(num), CAST(sum("dec") AS VARCHAR), count(num), min(num), max(num) FROM ${NAME}` });
    const [num, dec, ...exact] = q.rows[0];
    const cents = rows.reduce((s, x) => s + (x.row[col("dec")] === null ? 0 : Math.round(Number(x.row[col("dec")]) * 100)), 0);
    // A sum of decimals is exact, to the last digit.
    if (Math.round(Number(dec) * 100) !== cents || !/\.\d\d$/.test(dec)) throw new Error(`sum(dec) is ${dec}, expected ${cents} cents`);
    const [, want, off] = results(rows)[0];
    return [shown, near(num, want, off, "sum(num)"), dec, exact];
  };
  const ready = await check("formulas", async () => {
    await settle(c, area, () => c.call("sheet_set", { sheet, inputs: list.map(([value], row) => ({ row, column: 0, value })) }));
    return compare(all);
  });
  if (!ready) return;
  await check("formulas_after_edit", async () => {
    await settle(c, area, () => edit(plain.view_id, record, "num", -200000.01));
    return compare(changed(record, "num", -200000.01));
  });
  await check("formulas_after_undo", async () => {
    await settle(c, area, () => b.undo(c));
    return compare(all);
  });
}
