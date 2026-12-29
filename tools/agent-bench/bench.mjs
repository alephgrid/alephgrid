#!/usr/bin/env node
// What does an agent gain from working on a big table through Alephgrid's MCP tools?
// See README.md. Node 22 or later, no packages.

import { chmodSync, existsSync, mkdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { totalmem, cpus } from "node:os";
import { basename, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { writeCsv } from "./lib/data.mjs";
import { probe, probeMarkdown } from "./lib/probe.mjs";
import { countedCost, loadAgent, needsPrice, runOnce, secretValues } from "./lib/runner.mjs";
import { markdown, score } from "./lib/score.mjs";
import { Server } from "./lib/server.mjs";
import { agree, fromCsv, fromSql } from "./lib/truth.mjs";

const HELP = `node tools/agent-bench/bench.mjs COMMAND [options]

  prepare   make the data, import it and work out the right answers
              --rows N (200000)  --seed N (1)
  run       run an agent on every question and score it
              --agent FILE  --mode both|file|alephgrid (both)  --repeats N (3)  --out DIR
              --max-total-cost USD (needed, no default: stop before all runs together pass it)
              for each run: --time-limit SECONDS (300)  --max-tokens N (250000)  --max-cost USD (1)
              --files both|csv|parquet (both)  --questions q01,q02
  probe     answer every question through the MCP tools with a script, and count the bytes
  score     score runs again: score DIR [DIR...] --out DIR
  selftest  prove the kit without any AI: the probe, then two scripted agents in both modes

For all but score:
  --data DIR (bench-results/agent-bench)   --bin FILE (alephgrid)
  --port N (7925)   --memory SIZE (1GB)`;

const { values: opt, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    data: { type: "string", default: "bench-results/agent-bench" }, bin: { type: "string", default: "alephgrid" },
    port: { type: "string", default: "7925" }, memory: { type: "string", default: "1GB" },
    rows: { type: "string", default: "200000" }, seed: { type: "string", default: "1" },
    agent: { type: "string" }, mode: { type: "string", default: "both" }, repeats: { type: "string", default: "3" }, out: { type: "string" },
    "time-limit": { type: "string", default: "300" }, "max-tokens": { type: "string", default: "250000" }, "max-cost": { type: "string", default: "1" }, "max-total-cost": { type: "string" },
    files: { type: "string", default: "both" }, questions: { type: "string" }, help: { type: "boolean", short: "h" },
  },
});
const kitDir = fileURLToPath(new URL(".", import.meta.url)).replace(/\/$/, "");
const data = resolve(opt.data), manifestFile = join(data, "manifest.json"), truthFile = join(data, "truth.json");
const { questions } = JSON.parse(readFileSync(join(kitDir, "questions.json"), "utf8"));
const promptText = readFileSync(join(kitDir, "prompt.md"), "utf8");
const json = (f) => JSON.parse(readFileSync(f, "utf8"));
const save = (f, o) => writeFileSync(f, JSON.stringify(o, null, 2) + "\n");
const whole = (k) => { const n = Number(opt[k]); if (!Number.isInteger(n) || n < 1) throw new Error(`--${k} must be a whole number above 0`); return n; };
const seconds = async (f) => { const t = performance.now(); const value = await f(); return [value, Math.round((performance.now() - t) / 10) / 100]; };

let server = null;
const startServer = async (dir) => (server = await Server.start({ bin: opt.bin, dataDir: join(data, dir), port: whole("port"), memory: opt.memory, log: join(data, "server.log") }));
const stopServer = async () => { const s = server; server = null; await s?.stop(); };
for (const s of ["SIGINT", "SIGTERM"]) process.once(s, async () => { await stopServer(); process.exit(130); });

function prepared() {
  if (!existsSync(manifestFile) || !existsSync(truthFile)) throw new Error(`there is no finished data in ${data}; run "prepare" first`);
  return { manifest: json(manifestFile), truth: json(truthFile).answers };
}
const about = (m) => ({ Rows: m.rows.toLocaleString("en-US"), Seed: m.seed, Alephgrid: m.version, "Memory for the database": opt.memory, Machine: `${cpus()[0].model}, ${Math.round(totalmem() / 2 ** 30)} GB` });

async function prepare() {
  const rows = whole("rows"), seed = whole("seed");
  if (existsSync(manifestFile)) throw new Error(`${data} already holds data; choose another folder or remove it`);
  mkdirSync(data, { recursive: true, mode: 0o700 });
  for (const d of ["stage", "server"]) if (existsSync(join(data, d))) throw new Error(`${join(data, d)} is left from an unfinished "prepare"; remove ${data} and start again`);
  const csv = join(data, "orders.csv"), parquet = join(data, "orders.parquet"), time = {};
  let made, workbook, sql, version, rss;
  [made, time.write_csv] = await seconds(() => writeCsv(csv, rows, seed));
  console.error(`wrote ${rows} rows`);

  // The Parquet file is Alephgrid's own export of the imported CSV file.
  await startServer("stage");
  let first;
  [first, time.import_csv] = await seconds(() => server.importFile("stage", csv, "orders.csv", "orders"));
  [, time.export_parquet] = await seconds(() => server.exportParquet(first, "orders", parquet));
  await stopServer();
  rmSync(join(data, "stage"), { recursive: true });

  // The workbook the agents see comes from that Parquet file. So when the two paths below
  // agree, the CSV file, the Parquet file and the workbook hold the same data.
  await startServer("server");
  [workbook, time.import_parquet] = await seconds(() => server.importFile("Orders", parquet, "orders.parquet", "orders"));
  const session = await server.sql(workbook);
  [sql, time.truth_by_sql] = await seconds(() => fromSql(session.query, questions));
  const columns = (await session.query("SELECT * FROM orders LIMIT 0")).columns;
  session.close();
  version = (await server.json("GET", "/api/config")).version ?? "unknown";
  rss = await server.rssMb();
  await stopServer();
  if (columns.join() !== "order_id,ordered_at,shipped_on,customer_id,region,product,quantity,unit_price,status,note") throw new Error(`unexpected columns in the workbook: ${columns}`);

  let csvAnswers;
  [csvAnswers, time.truth_by_csv] = await seconds(() => fromCsv(csv, rows, questions));
  const answers = agree(sql, csvAnswers, questions);
  save(truthFile, { rows, seed, answers, by_sql: sql, by_csv: csvAnswers });
  for (const f of [csv, parquet]) chmodSync(f, 0o444);
  const sizes = { csv: made.bytes, parquet: statSync(parquet).size };
  save(manifestFile, { ...made, workbook, version, sizes, seconds: time, server_rss_mb: rss, memory: opt.memory });
  console.log(`the two ways to work out the answers agree on ${Object.keys(answers).length} of ${questions.length} questions`);
  console.log(JSON.stringify({ sizes, seconds: time, server_rss_mb: rss }));
}

async function runProbe(outDir = join(data, "probe")) {
  const { manifest, truth } = prepared();
  mkdirSync(outDir, { recursive: true });
  await startServer("server");
  let result;
  try { result = await probe({ server, workbook: manifest.workbook, questions, truth }); } finally { await stopServer(); }
  save(join(outDir, "probe.json"), { about: about(manifest), ...result });
  writeFileSync(join(outDir, "probe.md"), probeMarkdown(result, about(manifest)));
  const right = result.questions.filter((q) => q.right).length;
  console.log(`through the MCP tools: ${right} of ${questions.length} right; ${join(outDir, "probe.md")}`);
  return right;
}

function writeResults(outDir, runs, truth, facts) {
  const s = score({ questions, truth, runs, about: facts });
  save(join(outDir, "results.json"), s);
  writeFileSync(join(outDir, "results.md"), markdown(s));
  return s;
}

// The scripted agents of this kit use no model, so they cost nothing.
const scripted = (file) => ["fake-right.json", "fake-wrong.json"].some((f) => realpathSync(file) === realpathSync(join(kitDir, "agents", f)));
const usd = (n) => `${Math.round(n * 1e4) / 1e4} USD`;

async function run({ agentFile, outDir, mode = opt.mode, repeats = whole("repeats"), limits, maxTotal, chosen = questions }) {
  const { manifest, truth } = prepared();
  if (!["both", "file", "alephgrid"].includes(mode)) throw new Error("--mode is both, file or alephgrid");
  if (!["both", "csv", "parquet"].includes(opt.files)) throw new Error("--files is both, csv or parquet");
  const agent = loadAgent(agentFile);
  if (maxTotal === undefined && !scripted(agentFile)) throw new Error("--max-total-cost USD is needed: this agent can cost money, and the limit is for all runs together");
  if (maxTotal !== undefined) {
    needsPrice(agent, agentFile);
    if (maxTotal < limits.cost) throw new Error(`--max-total-cost ${maxTotal} is less than one run may cost (--max-cost ${limits.cost})`);
  }
  if (existsSync(join(outDir, "runs.jsonl"))) throw new Error(`${outDir} already holds runs; choose another folder with --out`);
  mkdirSync(outDir, { recursive: true });
  const files = ["csv", "parquet"].filter((k) => opt.files === "both" || opt.files === k).map((k) => join(data, `orders.${k}`));
  const modes = mode === "both" ? ["file", "alephgrid"] : [mode], n = modes.length * repeats * chosen.length;
  const facts = { Agent: agent.name, ...about(manifest), Repeats: repeats, "Files in the file mode": files.map((f) => basename(f)).join(", "), "Time limit": `${limits.seconds} seconds`, "Token cap": limits.tokens.toLocaleString("en-US"), "Cost cap": `${limits.cost} USD`, ...(maxTotal === undefined ? {} : { "Total cost limit": `${maxTotal} USD` }), Started: new Date().toISOString() };
  save(join(outDir, "run.json"), { about: facts, agent, manifest, limits, max_total_cost: maxTotal, questions: chosen.map((q) => q.id), truth_file: truthFile });
  console.error(maxTotal === undefined ? `${n} runs of a scripted agent. They cost nothing.` : `${n} runs, up to ${usd(limits.cost)} each. The benchmark stops before they pass ${usd(maxTotal)} together.`);
  const runs = [];
  let spent = 0, stoppedEarly = null;
  rounds: for (let rep = 1; rep <= repeats; rep++) {
    // Every other round starts with the other mode, so that neither always runs first.
    for (const m of rep % 2 ? modes : [...modes].reverse()) {
      if (m === "alephgrid") await startServer("server");
      try {
        for (const q of chosen) {
          // The small number is for sums such as 0.1 + 0.2.
          if (maxTotal !== undefined && spent + limits.cost > maxTotal + 1e-9) {
            stoppedEarly = `after ${runs.length} of ${n} runs: ${usd(spent)} so far, and one more run may cost ${usd(limits.cost)}, which could pass the limit of ${usd(maxTotal)}`;
            break rounds;
          }
          const connection = m === "alephgrid" ? await server.connect(manifest.workbook, `bench ${q.id} ${rep}`) : null;
          let r;
          try {
            r = await runOnce({
              agent, mode: m, files, limits, prompt: promptText.replace("{question}", () => q.text), dataDir: data, kitDir, rawDir: join(outDir, "raw", m, q.id, String(rep)),
              mcp: connection && { url: `${server.url}/mcp`, token: connection.token }, secretWords: secretValues(agent.env), forbidden: ["truth.json", "questions.json"],
            });
          } finally {
            const seen = connection && await server.disconnect(connection.id);
            if (r && seen) r.server_saw = seen;
          }
          const record = { mode: m, question: q.id, repeat: rep, ...r };
          if (maxTotal !== undefined) spent += record.counted_cost_usd = countedCost(r, agent.price, limits.cost);
          runs.push(record);
          writeFileSync(join(outDir, "runs.jsonl"), JSON.stringify(record) + "\n", { flag: "a" });
          console.error(`${m} ${q.id} round ${rep}: ${r.status}, ${r.seconds} s, ${r.usage?.total_tokens ?? "?"} tokens${maxTotal === undefined ? "" : `; total so far ${usd(spent)} of ${usd(maxTotal)}`}`);
          if (runs.length === 3 && runs.every((x) => x.status === "failed")) throw new Error(`the first three runs failed; see ${join(outDir, "raw", m, q.id)}. Is the agent command right?`);
        }
      } finally { if (m === "alephgrid") await stopServer(); }
    }
  }
  if (maxTotal !== undefined) facts["Total cost counted"] = usd(spent);
  if (stoppedEarly) facts["NOT COMPLETE, stopped"] = stoppedEarly;
  const s = writeResults(outDir, runs, truth, facts);
  if (maxTotal !== undefined) console.log(`total cost: ${usd(spent)} of ${usd(maxTotal)} for ${runs.length} runs`);
  if (stoppedEarly) { console.error(`stopped ${stoppedEarly}. The results hold only the runs that were made.`); process.exitCode = 1; }
  console.log(`${join(outDir, "results.md")}: ${s.modes.map((m) => `${m} ${s.totals[m].right} right, ${s.totals[m].wrong} wrong, ${s.totals[m].none} none`).join("; ")}`);
  return s;
}

function rescore() {
  const dirs = positionals.slice(1).map((d) => resolve(d));
  if (!dirs.length || !opt.out) throw new Error("score DIR [DIR...] --out DIR");
  const metas = dirs.map((d) => json(join(d, "run.json")));
  const first = metas[0], t = json(first.truth_file);
  for (const m of metas) if (m.manifest.rows !== t.rows || m.manifest.seed !== t.seed) throw new Error("these runs are not all over the data of the truth file");
  const same = (m) => JSON.stringify([m.agent, m.limits, m.about["Files in the file mode"], m.about.Machine, m.about.Alephgrid]);
  if (metas.some((m) => same(m) !== same(first))) throw new Error("these runs used different agents, limits, files, machines or versions; score them apart");
  const runs = dirs.flatMap((d) => readFileSync(join(d, "runs.jsonl"), "utf8").trim().split("\n").map((l) => JSON.parse(l)));
  mkdirSync(resolve(opt.out), { recursive: true });
  writeResults(resolve(opt.out), runs, t.answers, { ...first.about, Repeats: metas.map((m) => m.about.Repeats).join(" and "), Folders: dirs.map((d) => basename(d)).join(", ") });
  console.log(join(resolve(opt.out), "results.md"));
}

async function selftest() {
  const outDir = resolve(opt.out ?? join(data, "selftest"));
  if (existsSync(outDir)) throw new Error(`${outDir} is there already; choose another folder with --out`);
  const problems = [];
  const expect = (what, got, want) => { const ok = JSON.stringify(got) === JSON.stringify(want); console.log(`${ok ? "ok  " : "FAIL"} ${what}: ${JSON.stringify(got)}`); if (!ok) problems.push(`${what}: wanted ${JSON.stringify(want)}`); };
  expect("right answers through the MCP tools", await runProbe(join(outDir, "probe")), questions.length);
  const limits = { seconds: 4, tokens: 1_000_000, cost: 1 };
  const all = questions.length, fifth = all / 5;
  const right = await run({ agentFile: join(kitDir, "agents/fake-right.json"), outDir: join(outDir, "fake-right"), mode: "both", repeats: 2, limits: { ...limits, seconds: 60 } });
  const wrong = await run({ agentFile: join(kitDir, "agents/fake-wrong.json"), outDir: join(outDir, "fake-wrong"), mode: "both", repeats: 1, limits });
  for (const m of ["file", "alephgrid"]) {
    const a = right.totals[m], b = wrong.totals[m];
    expect(`${m}, always right: right, wrong, none`, [a.right, a.wrong, a.none], [2 * all, 0, 0]);
    expect(`${m}, always right: median tokens`, a.median_total_tokens, 1050);
    expect(`${m}, always wrong: right, wrong, none`, [b.right, b.wrong, b.none], [0, fifth, 4 * fifth]);
    expect(`${m}, always wrong: reasons`, b.reasons_for_none, { "out of time": fifth, "over the cap": fifth, "no answer line": fifth, failed: fifth });
  }
  if (problems.length) throw new Error(`the self-test failed:\n  ${problems.join("\n  ")}`);
  console.log("the self-test passed");
}

const command = positionals[0];
try {
  if (opt.help || !command) console.log(HELP);
  else if (command === "prepare") await prepare();
  else if (command === "probe") await runProbe();
  else if (command === "score") rescore();
  else if (command === "selftest") await selftest();
  else if (command === "run") {
    if (!opt.agent) throw new Error("--agent FILE is needed: see README.md");
    const cost = Number(opt["max-cost"]);
    if (!(cost > 0)) throw new Error("--max-cost must be above 0");
    const maxTotal = opt["max-total-cost"] === undefined ? undefined : Number(opt["max-total-cost"]);
    if (maxTotal !== undefined && !(maxTotal > 0 && Number.isFinite(maxTotal))) throw new Error("--max-total-cost must be a number above 0");
    const wanted = opt.questions?.split(","), chosen = wanted ? questions.filter((q) => wanted.includes(q.id)) : questions;
    if (wanted && chosen.length !== wanted.length) throw new Error("--questions names a question that does not exist");
    await run({
      agentFile: resolve(opt.agent), outDir: resolve(opt.out ?? join(data, `run-${new Date().toISOString().replace(/[:.]/g, "-")}`)), chosen,
      limits: { seconds: whole("time-limit"), tokens: whole("max-tokens"), cost }, maxTotal,
    });
  } else throw new Error(`unknown command ${command}; see --help`);
} catch (e) {
  console.error(`error: ${e.message}`);
  process.exitCode = 1;
} finally {
  await stopServer();
}
