// node --test tools/agent-bench/test.mjs     (no server, no agent)

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { writeCsv } from "./lib/data.mjs";
import { Output, agentEnv, countedCost, hider, loadAgent, needsPrice } from "./lib/runner.mjs";
import { judge, outcome, readAnswer } from "./lib/score.mjs";
import { agree, fromCsv } from "./lib/truth.mjs";

const { questions } = JSON.parse(readFileSync(new URL("./questions.json", import.meta.url), "utf8"));

test("the answer line", () => {
  assert.equal(readAnswer("ANSWER: 1\nmore\n**ANSWER: 2.50**"), 2.5);
  assert.deepEqual(readAnswer('- ANSWER: ["a", "b"]'), ["a", "b"]);
  assert.equal(readAnswer("ANSWER: 1,234.50"), "1,234.50");
  assert.equal(readAnswer("The ANSWER is 4"), undefined);
  assert.equal(readAnswer("ANSWER:"), undefined);
});

test("judging by answer type", () => {
  const n = { type: "number", abs_tolerance: 0.005 };
  assert.ok(judge(n, "$1,234.50", 1234.504));
  assert.ok(!judge(n, 1234.52, 1234.504));
  assert.ok(!judge(n, "about 1234.50", 1234.5));
  assert.ok(!judge({ type: "number", abs_tolerance: 0 }, "NOT IN DATA", 0));
  assert.ok(judge({ type: "text" }, " central ", "Central"));
  assert.ok(!judge({ type: "list" }, ["b", "a"], ["a", "b"]));
  assert.ok(judge({ type: "set" }, ["b", "a"], ["a", "b"]));
  assert.ok(!judge({ type: "set" }, ["a", "a", "b"], ["a", "b"]));
  assert.ok(!judge({ type: "set" }, ["a"], ["a", "b"]));
  assert.ok(judge({ type: "not_in_data" }, "Not in data.", "NOT IN DATA"));
  assert.ok(!judge({ type: "not_in_data" }, 0, "NOT IN DATA"));
  assert.equal(outcome(n, { status: "out of time", answer: 1 }, 1), "none");
});

test("tokens: steps that share an id count once, and the final report wins", () => {
  const o = new Output(loadAgent(new URL("./agents/fake-right.json", import.meta.url)).output);
  o.add('{"type":"step","id":"a","usage":{"input":5,"output":1}}\n{"type":"step","id":"a","usage":{"inp');
  o.add('ut":7,"output":2}}\n{"type":"step","id":"b","usage":{"input":10,"output":0}}\nnot json\n');
  assert.equal(o.usage().total_tokens, 19);
  o.add('{"type":"end","text":"ANSWER: 1","usage":{"input":20,"output":3}}');
  assert.equal(o.end(), "ANSWER: 1");
  assert.equal(o.usage().total_tokens, 23);
});

test("every agent file loads and its commands are valid shell", () => {
  const dir = new URL("./agents/", import.meta.url);
  for (const f of readdirSync(dir).filter((x) => x.endsWith(".json"))) {
    for (const c of Object.values(loadAgent(new URL(f, dir)).command)) execFileSync("/bin/sh", ["-n", "-c", c]);
  }
});

test("the data is the same every time, and a disagreement about the truth is an error", async () => {
  const dir = mkdtempSync(join(tmpdir(), "bench-test-"));
  try {
    const [a, b, c] = ["a.csv", "b.csv", "c.csv"].map((f) => join(dir, f));
    await writeCsv(a, 20_000, 7);
    await writeCsv(b, 20_000, 7);
    await writeCsv(c, 20_000, 8);
    assert.ok(readFileSync(a).equals(readFileSync(b)));
    assert.ok(!readFileSync(a).equals(readFileSync(c)));
    const truth = await fromCsv(a, 20_000, questions);
    assert.equal(truth.q02, 20_000);
    assert.equal(truth.q13.length, 7);
    assert.equal(Object.keys(agree(truth, truth, questions)).length, questions.length);
    assert.throws(() => agree({ ...truth, q18: truth.q18 + 1 }, truth, questions), /disagree on 1 of 20[\s\S]*q18/);
    assert.throws(() => agree({ ...truth, q19: { columns: ["cost"], notes: 0 } }, truth, questions), /q19/);
  } finally { rmSync(dir, { recursive: true }); }
});

// The file mode needs no server, so these run the real command with the scripted agents.
const kit = (f) => new URL(f, import.meta.url).pathname;
async function withData(use) {
  const dir = mkdtempSync(join(tmpdir(), "bench-test-"));
  try {
    const csv = join(dir, "orders.csv");
    await writeCsv(csv, 20000, 1);
    writeFileSync(join(dir, "truth.json"), JSON.stringify({ rows: 20000, seed: 1, answers: await fromCsv(csv, 20000, questions) }));
    writeFileSync(join(dir, "manifest.json"), JSON.stringify({ rows: 20000, seed: 1, version: "none" }));
    const bench = (agent, out, args, env = process.env) => {
      const r = spawnSync(process.execPath, [kit("bench.mjs"), "run", "--data", dir, "--out", join(dir, out), "--agent", agent, "--mode", "file", "--files", "csv", "--repeats", "1", ...args], { encoding: "utf8", env });
      const file = join(dir, out, "runs.jsonl");
      return { ...r, runs: existsSync(file) ? readFileSync(file, "utf8").trim().split("\n").map((l) => JSON.parse(l)) : [] };
    };
    const agentFile = (name, change) => {
      const a = JSON.parse(readFileSync(kit("agents/fake-right.json"), "utf8"));
      change(a);
      writeFileSync(join(dir, name), JSON.stringify(a));
      return join(dir, name);
    };
    await use({ dir, bench, agentFile });
  } finally { rmSync(dir, { recursive: true, force: true }); }
}

test("the total limit stops the benchmark before a run that could pass it", () => withData(({ dir, bench, agentFile }) => {
  // Each run reports 1000 tokens in and 50 out: 0.1 + 0.1 USD at this price.
  const priced = agentFile("priced.json", (a) => { a.price = { input: 100, output: 2000 }; });
  const r = bench(priced, "limited", ["--max-cost", "0.3", "--max-total-cost", "1"]);
  // 0.8 + 0.3 would pass 1, so the fifth run does not start.
  assert.equal(r.runs.length, 4, r.stderr);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /total so far 0\.2 USD of 1 USD[^]*total so far 0\.8 USD of 1 USD[^]*stopped after 4 of 20 runs/);
  assert.match(r.stdout, /total cost: 0\.8 USD of 1 USD for 4 runs/);
  assert.match(readFileSync(join(dir, "limited/results.md"), "utf8"), /NOT COMPLETE/);
  // Exactly at the limit is allowed: 0.2 + 0.2 + 0.2 = 0.6.
  const exact = bench(priced, "exact", ["--max-cost", "0.2", "--max-total-cost", "0.6", "--questions", "q01,q02,q03"]);
  assert.equal(exact.runs.length, 3, exact.stderr);
  assert.equal(exact.status, 0, exact.stderr);
  // The price also holds each run to its own limit.
  const dear = bench(priced, "dear", ["--max-cost", "0.15", "--max-total-cost", "1", "--questions", "q01"]);
  assert.equal(dear.runs[0].status, "over the cap");
  assert.ok(dear.runs[0].counted_cost_usd >= 0.15);
}));

test("no agent that can cost money starts without a total limit and a way to count", () => withData(({ dir, bench, agentFile }) => {
  const refused = (agent, args, why) => {
    const r = bench(agent, "refused", args);
    assert.equal(r.status, 1);
    assert.match(r.stderr, why);
    assert.ok(!existsSync(join(dir, "refused")), "nothing was started");
  };
  refused(kit("agents/claude-code.json"), [], /--max-total-cost USD is needed/);
  const copy = agentFile("copy.json", () => {});
  refused(copy, [], /--max-total-cost USD is needed/);
  refused(copy, ["--max-total-cost", "5"], /reports no cost, so "price" must give .* input, output/);
  for (const bad of ["0", "x", "Infinity"]) refused(copy, ["--max-total-cost", bad], /must be a number above 0/);
  refused(agentFile("priced.json", (a) => { a.price = { input: 1, output: 1 }; }), ["--max-total-cost", "0.5"], /less than one run may cost/);
  assert.doesNotThrow(() => needsPrice(loadAgent(kit("agents/claude-code.json")), "x"));
}));

test("what a run counts towards the total", () => {
  const usage = { input_tokens: 1e6, cache_write_tokens: 0, cache_read_tokens: 0, output_tokens: 0 }, price = { input: 3 };
  const count = (r, p = price) => countedCost({ status: "finished", usage_complete: true, ...r }, p, 1);
  assert.equal(count({ usage: { ...usage, cost_usd: 0.25 } }), 0.25);
  assert.equal(count({ usage }), 3);
  assert.equal(count({ usage: null }), 1);
  assert.equal(count({ usage }, null), 1);
  // Stopped before the end: the limit at least.
  assert.equal(count({ usage: { ...usage, input_tokens: 10 }, usage_complete: false, status: "out of time" }), 1);
  assert.equal(count({ usage, usage_complete: false, status: "out of time" }), 3);
});

test("an agent gets only the listed variables", () => withData(({ dir, bench, agentFile }) => {
  const from = { PATH: "p", HOME: "h", LC_ALL: "C", LANGUAGE: "x", MY_KEY: "k", OTHER_KEY: "o", ALEPHGRID_HOST: "a" };
  assert.deepEqual(agentEnv(["MY_KEY"], from), { PATH: "p", HOME: "h", LC_ALL: "C", MY_KEY: "k" });
  const file = agentFile("env.json", (a) => { a.env = ["BENCH_NAMED"]; a.price = { input: 1, output: 1 }; });
  const env = { PATH: process.env.PATH, HOME: dir, TMPDIR: tmpdir(), LANG: "C", LC_ALL: "C", TERM: "dumb", BENCH_NAMED: "made-up", BENCH_UNNAMED: "made-up", SOME_CLOUD_SECRET: "made-up", ALEPHGRID_HOST: "x" };
  const r = bench(file, "env", ["--max-total-cost", "1", "--questions", "q01"], env);
  assert.equal(r.status, 0, r.stderr);
  const lines = readFileSync(join(dir, "env/raw/file/q01/1/stdout.txt"), "utf8").trim().split("\n").map((l) => JSON.parse(l));
  // The shell and macOS add these themselves.
  const own = ["PWD", "OLDPWD", "SHLVL", "_", "__CF_USER_TEXT_ENCODING"];
  assert.deepEqual(lines.find((l) => l.type === "env").names.filter((k) => !own.includes(k)), ["BENCH_NAMED", "HOME", "LANG", "LC_ALL", "PATH", "TERM", "TMPDIR"]);
  assert.throws(() => loadAgent(agentFile("bad.json", (a) => { a.env = ["ALEPHGRID_HOST"]; })), /"env"/);
}));

test("the values of named variables are not saved", () => withData(({ dir, bench, agentFile }) => {
  const key = 'made-up "key" 123456', part = "made-up ";
  const file = agentFile("leaky.json", (a) => {
    a.env = ["BENCH_KEY", "BENCH_PART", "BENCH_SHORT"];
    a.price = { input: 1, output: 1 };
    // As a model with a shell could: it prints all it has, on both outputs, and answers with the key.
    a.command.file = `env; env >&2; node -e 'console.log(JSON.stringify({ type: "end", text: "ANSWER: " + JSON.stringify([process.env.BENCH_KEY]), usage: { input: 1, output: 1 } }))'`;
  });
  const r = bench(file, "leaky", ["--max-total-cost", "1", "--questions", "q01"], { PATH: process.env.PATH, HOME: dir, BENCH_KEY: key, BENCH_PART: part, BENCH_SHORT: "short" });
  assert.equal(r.status, 0, r.stderr);
  const saved = readdirSync(join(dir, "leaky"), { recursive: true, withFileTypes: true }).filter((f) => f.isFile()).map((f) => [f.name, readFileSync(join(f.parentPath, f.name), "utf8")]);
  assert.ok(saved.length >= 6);
  for (const [name, text] of saved) assert.ok(!text.includes("made-up") && !text.includes("123456"), name);
  for (const name of ["stdout.txt", "stderr.txt"]) assert.match(saved.find(([n]) => n === name)[1], /BENCH_KEY=\[secret\]\n/);
  assert.match(saved.find(([n]) => n === "stdout.txt")[1], /BENCH_SHORT=short/);
  assert.deepEqual(r.runs[0].answer, ["[secret]"]);
  assert.deepEqual(hider(["12345678"], "tok")({ a: ["x12345678", 5, null], tok: "tok" }), { a: ["x[secret]", 5, null], "[token]": "[token]" });
}));
