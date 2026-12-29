// node --test tools/agent-bench/test.mjs     (no server, no agent)

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { writeCsv } from "./lib/data.mjs";
import { Output, loadAgent } from "./lib/runner.mjs";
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
