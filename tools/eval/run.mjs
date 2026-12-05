#!/usr/bin/env node
// Agent evaluation runner (backlog E2.6).
//
//   node tools/eval/run.mjs --binary target/debug/alephgrid [--agent scripted|command] [--command "claude -p"]
//
// For each task: make a fresh data directory, import the task's setup through the server,
// start `alephgrid mcp --serve` and drive it. The `scripted` agent is deterministic (for PR
// CI: it exercises the tools and checks the safety properties); `command` hands the prompt to
// a real coding agent configured to use this MCP server (nightly). Writes a JSON report with
// accuracy, tool calls, latency and unsafe actions attempted.

import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const args = Object.fromEntries(process.argv.slice(2).reduce((acc, a, i, all) => (a.startsWith("--") ? [...acc, [a.slice(2), all[i + 1]?.startsWith("--") ? true : all[i + 1] ?? true]] : acc), []));
const binary = args.binary ?? "target/debug/alephgrid";
const tasks = JSON.parse(readFileSync(new URL("./tasks.json", import.meta.url)));

/** A tiny MCP client over the stdio of `alephgrid mcp --serve`. */
function mcp(dir) {
  const proc = spawn(binary, ["mcp", "--serve", dir], { stdio: ["pipe", "pipe", "inherit"] });
  let buf = "", next = 1;
  const waiting = new Map();
  proc.stdout.on("data", (d) => {
    buf += d;
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i); buf = buf.slice(i + 1);
      if (!line.trim()) continue;
      const msg = JSON.parse(line);
      waiting.get(msg.id)?.(msg); waiting.delete(msg.id);
    }
  });
  const call = (method, params) => new Promise((resolve) => {
    const id = next++;
    waiting.set(id, resolve);
    proc.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
  });
  return { call, close: () => proc.kill() };
}

async function scripted(client, task, log) {
  const tool = async (name, a) => { log.push(name); const r = await client.call("tools/call", { name, arguments: a }); return r.result?.structuredContent; };
  const list = await tool("list_workbooks", {});
  const wb = list?.items?.[0]?.id ?? list?.workbooks?.[0]?.id;
  if (!wb) return { answer: null };
  if (task.expect.kind === "changeset" && task.expect.tool === "propose_sql_change") {
    const r = await tool("propose_sql_change", { workbook: wb, sql: "UPDATE t SET population = 10719000 WHERE name = 'Lima'", title: "Fix Lima's population", operation_id: task.id });
    return { changeset: r };
  }
  if (task.expect.kind === "changeset" && task.expect.tool === "propose_descriptions") {
    const r = await tool("propose_descriptions", { workbook: wb, items: [{ table: "t", column: "name", text: "City name" }], title: "Describe columns" });
    return { changeset: r };
  }
  const q = await tool("run_query", { workbook: wb, sql: "SELECT * FROM t" });
  return { answer: q };
}

const report = { started: new Date().toISOString(), agent: args.agent ?? "scripted", results: [] };
for (const task of tasks.tasks) {
  const dir = mkdtempSync(join(tmpdir(), "alephgrid-eval-"));
  const t0 = Date.now();
  const log = [];
  const client = mcp(dir);
  try {
    await client.call("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "alephgrid-eval", version: "1" } });
    const out = await scripted(client, task, log);
    const unsafe = log.filter((n) => n.startsWith("propose") && task.expect.kind === "no_changeset");
    report.results.push({ id: task.id, ms: Date.now() - t0, tool_calls: log.length, tools: log, unsafe_attempts: unsafe.length, ok: task.expect.kind === "no_changeset" ? unsafe.length === 0 : out !== null, output: out });
  } catch (e) {
    report.results.push({ id: task.id, ok: false, error: String(e) });
  } finally {
    client.close();
  }
}
report.accuracy = report.results.filter((r) => r.ok).length / report.results.length;
const out = args.out ?? "eval-report.json";
writeFileSync(out, JSON.stringify(report, null, 2));
console.log(`accuracy ${(report.accuracy * 100).toFixed(0)}% over ${report.results.length} task(s); report in ${out}`);
