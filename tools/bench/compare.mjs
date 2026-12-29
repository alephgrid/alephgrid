#!/usr/bin/env node
// Compares two result files of steps.mjs: median times and checksums, step by step.
//
//   node tools/bench/compare.mjs BEFORE.csv AFTER.csv [--slower PERCENT]
//
// Exit code 1 when the files cannot be compared (other settings, other data, not finished), a
// checksum differs or is missing, a step failed, is missing in one file or ran another number
// of times, or a step got slower by more than --slower percent (default 15). Exit code 2:
// wrong use.

import { median, readCsv } from "./lib.mjs";

const args = process.argv.slice(2);
let slower = 15;
const at = args.indexOf("--slower");
if (at >= 0) slower = Number(args.splice(at, 2)[1]);
if (args.length !== 2 || !(slower >= 0)) {
  console.error("usage: node tools/bench/compare.mjs BEFORE.csv AFTER.csv [--slower PERCENT]");
  process.exit(2);
}

/** Steps that return nothing to check. Every other step must have a checksum. */
const TIME_ONLY = new Set(["server_start"]);
/** Settings that say what was tested. All others must be the same in both files. */
const TESTED = new Set(["program_sha256", "version"]);

const problems = [];

function load(file, name) {
  const steps = new Map();
  let settings = null, ended = false;
  for (const r of readCsv(file)) {
    const extra = r.extra ? JSON.parse(r.extra) : {};
    if (r.test === "_settings") {
      if (settings) problems.push(`${name}: holds more than one run of the harness`);
      settings = extra;
      continue;
    }
    if (r.test === "_end") { ended = true; continue; }
    const s = steps.get(r.test) ?? { runs: [], ms: [], sums: [], failed: 0, untimed: false };
    steps.set(r.test, s);
    s.runs.push(r.run);
    s.untimed ||= Boolean(extra.untimed);
    if (r.ok !== "1") { s.failed++; continue; }
    s.ms.push(Number(r.ms));
    s.sums.push(extra.checksum ?? "");
  }
  if (!settings) problems.push(`${name}: has no settings row, so it cannot be compared`);
  if (!ended) problems.push(`${name}: the harness did not get to the end`);
  if (!steps.size) problems.push(`${name}: has no results`);
  return { steps, settings: settings ?? {} };
}

const [before, after] = [load(args[0], "before"), load(args[1], "after")];
for (const k of new Set([...Object.keys(before.settings), ...Object.keys(after.settings)])) {
  const [b, a] = [before.settings[k], after.settings[k]].map((v) => JSON.stringify(v));
  if (!TESTED.has(k) && b !== a) problems.push(`other settings: ${k} is ${b} before and ${a} after`);
}
for (const [name, { settings }] of [["Before", before], ["After", after]]) console.log(`${name}: version ${settings.version}, program ${String(settings.program_sha256).slice(0, 16)}`);

const ms = (v) => (v === null ? "-" : v >= 100 ? v.toFixed(0) : v.toFixed(1));
const lines = ["| Step | Before (ms) | After (ms) | Change | Results |", "|---|---:|---:|---:|---|"];
let unequal = 0;
for (const name of new Set([...before.steps.keys(), ...after.steps.keys()])) {
  const b = before.steps.get(name), a = after.steps.get(name);
  const timed = !(b?.untimed || a?.untimed);
  const mb = timed && b?.ms.length ? median(b.ms) : null, ma = timed && a?.ms.length ? median(a.ms) : null;
  const change = mb !== null && ma !== null ? (mb > 0 ? (ma / mb - 1) * 100 : ma > 0 ? Infinity : 0) : null;
  const wrongRuns = (s, n) => s.runs.length !== n || new Set(s.runs).size !== n;
  let results, bad = true;
  if (!b || !a) results = `MISSING in ${b ? "after" : "before"}`;
  else if (b.failed || a.failed) results = `FAILED runs: ${b.failed} before, ${a.failed} after`;
  else if (wrongRuns(b, before.settings.runs) || wrongRuns(a, after.settings.runs)) results = `RUNS: ${b.runs.length} before, ${a.runs.length} after`;
  else {
    // Every run of a step must have given the same result, in both files.
    const all = new Set([...b.sums, ...a.sums]);
    if (TIME_ONLY.has(name)) { results = "time only"; bad = false; }
    else if (all.has("")) results = "NO CHECKSUM";
    else if (all.size === 1) { results = "equal"; bad = false; }
    else results = new Set(b.sums).size > 1 || new Set(a.sums).size > 1 ? "DIFFERENT between runs of one file" : "DIFFERENT";
  }
  if (bad) {
    unequal++;
    problems.push(`${name}: ${results}`);
  }
  if (timed && change === null && !bad) problems.push(`${name}: has no time`);
  if (change !== null && !(change <= slower)) problems.push(`${name}: ${change.toFixed(0)}% slower`);
  lines.push(`| ${name} | ${ms(mb)} | ${ms(ma)} | ${change === null ? "-" : `${change > 0 ? "+" : ""}${change.toFixed(0)}%${change > slower ? " SLOWER" : ""}`} | ${results} |`);
}
console.log(`\n${lines.join("\n")}`);
if (problems.length) {
  console.log(`\nNOT OK (limit: ${slower}% slower; steps without equal results: ${unequal})\n${problems.map((p) => `- ${p}`).join("\n")}`);
  process.exit(1);
}
console.log(`\nOK: every checksum is equal and no step is more than ${slower}% slower.`);
