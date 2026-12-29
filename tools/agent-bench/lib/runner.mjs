// Runs an agent command once for one question, in a fresh folder, with limits.

import { spawn } from "node:child_process";
import { constants, copyFileSync, linkSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { StringDecoder } from "node:string_decoder";
import { readAnswer } from "./score.mjs";

const at = (o, path) => path.split(".").reduce((x, k) => x?.[k], o);
const matches = (o, where) => o && typeof o === "object" && Object.entries(where ?? {}).every(([k, v]) => at(o, k) === v);
const quote = (s) => `'${String(s).replaceAll("'", "'\\''")}'`;
const KINDS = ["input", "cache_write", "cache_read", "output"];

function usageOf(o, spec) {
  const u = {};
  for (const k of KINDS) if (spec[k] !== undefined) { const v = at(o, spec[k]); if (typeof v === "number") u[k] = v; }
  if (!Object.keys(u).length) return null;
  if (spec.cost_usd) { const c = at(o, spec.cost_usd); if (typeof c === "number") u.cost_usd = c; }
  return u;
}

function total(u) {
  if (!u) return null;
  const [i, w, r, o] = KINDS.map((k) => u[k] ?? 0);
  return { input_tokens: i, cache_write_tokens: w, cache_read_tokens: r, output_tokens: o, new_tokens: i + w + o, total_tokens: i + w + r + o, ...(u.cost_usd === undefined ? {} : { cost_usd: u.cost_usd }) };
}

/** Follows the output as it comes, so that a cap can stop a run. */
export class Output {
  constructor(spec) { Object.assign(this, { spec: spec ?? { format: "text" }, text: "", rest: "", live: new Map(), final: null, answer: null, n: 0 }); }
  add(chunk) {
    this.text += chunk;
    if (this.spec.format !== "jsonl") return;
    const lines = (this.rest + chunk).split("\n");
    this.rest = lines.pop();
    lines.forEach((l) => this.line(l));
  }
  line(l) {
    let o;
    try { o = JSON.parse(l); } catch { return; }
    const { answer, usage, live } = this.spec;
    if (answer && matches(o, answer.where)) this.answer = at(o, answer.path) ?? this.answer;
    if (usage && matches(o, usage.where)) this.final = usageOf(o, usage) ?? this.final;
    if (live && matches(o, live.where)) {
      const u = usageOf(o, live);
      // Lines that share an id report on the same step: the last one counts.
      if (u) this.live.set(live.id ? at(o, live.id) ?? ++this.n : ++this.n, u);
    }
  }
  /** Did it report the counts of the whole run, not only of some steps? */
  get complete() { return this.final !== null; }
  /** What is known so far. */
  usage() {
    if (this.final) return total(this.final);
    if (!this.live.size) return null;
    const sum = {};
    for (const u of this.live.values()) for (const [k, v] of Object.entries(u)) sum[k] = (sum[k] ?? 0) + v;
    return total(sum);
  }
  end() {
    if (this.spec.format === "jsonl" && this.rest.trim()) this.line(this.rest);
    if (this.spec.format === "json") this.line(this.text);
    return this.spec.format === "text" || !this.spec.answer ? this.text : this.answer;
  }
}

export function loadAgent(file) {
  const a = JSON.parse(readFileSync(file, "utf8"));
  for (const m of ["file", "alephgrid"]) if (typeof a.command?.[m] !== "string") throw new Error(`${file}: "command" needs a text for "${m}"`);
  if (!["text", "json", "jsonl"].includes(a.output?.format)) throw new Error(`${file}: "output.format" is text, json or jsonl`);
  const env = a.env ?? [];
  if (!Array.isArray(env) || env.some((k) => typeof k !== "string" || !/^[A-Za-z_]\w*$/.test(k) || k.startsWith("ALEPHGRID_"))) throw new Error(`${file}: "env" is a list of names of variables, and none may start with ALEPHGRID_`);
  if (a.price !== undefined && (a.price === null || typeof a.price !== "object" || Object.entries(a.price).some(([k, v]) => !KINDS.includes(k) || !Number.isFinite(v) || v < 0))) throw new Error(`${file}: "price" holds USD for a million tokens, as numbers, for ${KINDS.join(", ")}`);
  return a;
}

/** Stops when nobody could say what a run of this agent cost. */
export function needsPrice(agent, file) {
  const { usage, live } = agent.output;
  if (usage?.cost_usd) return;
  const counted = KINDS.filter((k) => usage?.[k] !== undefined || live?.[k] !== undefined);
  if (!counted.length) throw new Error(`${file}: "output.usage" must say where the agent reports its cost ("cost_usd") or its tokens, or the total cost cannot be limited`);
  const missing = counted.filter((k) => agent.price?.[k] === undefined);
  if (missing.length) throw new Error(`${file}: the agent reports no cost, so "price" must give USD for a million tokens of: ${missing.join(", ")}`);
}

/** The cost that the agent reported, or else its tokens at the price of the agent file; null when neither is known. */
export function knownCost(u, price) {
  if (!u) return null;
  if (u.cost_usd !== undefined) return u.cost_usd;
  let sum = 0;
  for (const k of KINDS) if (u[`${k}_tokens`]) { if (price?.[k] === undefined) return null; sum += u[`${k}_tokens`] * price[k] / 1e6; }
  return sum;
}

/**
 * What one run counts towards the total. A run that was stopped or failed before it reported its
 * whole use counts as its limit at least, because the last step is missing in what is known.
 */
export function countedCost({ usage, usage_complete, status }, price, limit) {
  const known = knownCost(usage, price);
  return known !== null && (usage_complete || status === "finished") ? known : Math.max(limit, known ?? 0);
}

/** All that an agent gets of this process's environment: these, and the names in its file. */
export function agentEnv(names = [], from = process.env) {
  const always = ["PATH", "HOME", "TMPDIR", "LANG", "TERM"];
  return Object.fromEntries(Object.entries(from).filter(([k]) => always.includes(k) || k.startsWith("LC_") || names.includes(k)));
}

/**
 * The values that must not be saved: those of the variables the agent file names. Short ones stay,
 * as they would also hit ordinary text.
 */
export const secretValues = (names = [], from = process.env) => names.map((k) => from[k]).filter((v) => v?.length >= 8);

const inJson = (s) => JSON.stringify(s).slice(1, -1);

/** Takes secrets and the connection's token out of a text, or out of every text in a value. */
export function hider(secrets, token) {
  // The output is often JSON, or JSON in JSON, where a quote or a new line is written in another way.
  const by = new Map(secrets.map((w) => [w, "[secret]"]).concat(token ? [[token, "[token]"]] : [])
    .flatMap(([w, mark]) => [w, inJson(w), inJson(inJson(w))].map((x) => [x, mark])));
  // Longest first, as one may be a part of another; in one pass, so that no mark is changed again.
  const words = [...by.keys()].sort((a, b) => b.length - a.length).map((w) => w.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&"));
  const any = words.length ? new RegExp(words.join("|"), "g") : null;
  const hide = (v) => {
    if (typeof v === "string") return any ? v.replace(any, (w) => by.get(w)) : v;
    if (Array.isArray(v)) return v.map(hide);
    if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [hide(k), hide(x)]));
    return v;
  };
  return hide;
}

/** The working folder of one run: the data files alone, or nothing. Links, so no room is used. */
function workFolder(root, files) {
  const dir = join(root, "work");
  mkdirSync(dir);
  for (const f of files) {
    const to = join(dir, basename(f));
    try { linkSync(f, to); } catch { copyFileSync(f, to, constants.COPYFILE_FICLONE); }
  }
  return dir;
}

export async function runOnce({ agent, mode, prompt, files, mcp, limits, rawDir, secretWords, dataDir, kitDir, forbidden }) {
  const root = mkdtempSync(join(tmpdir(), "bench-"));
  const stamps = files.map((f) => ({ f, s: statSync(f) }));
  let child = null, timer = null, force = null;
  const signal = (s) => { try { process.kill(-child.pid, s); } catch { /* already gone */ } };
  const interrupted = () => { if (child) signal("SIGKILL"); };
  process.on("exit", interrupted);
  try {
    const work = workFolder(root, mode === "file" ? files : []);
    const own = join(root, "session");
    mkdirSync(own, { mode: 0o700 });
    const promptFile = join(own, "prompt.txt");
    writeFileSync(promptFile, prompt);
    const values = { prompt_file: promptFile, workdir: work, max_tokens: limits.tokens, max_cost_usd: limits.cost, time_limit: limits.seconds, data_dir: dataDir, kit: kitDir, mcp_url: "", mcp_config: "" };
    const env = agentEnv(agent.env);
    if (mode === "alephgrid") {
      values.mcp_url = mcp.url;
      values.mcp_config = join(own, "mcp.json");
      writeFileSync(values.mcp_config, JSON.stringify({ mcpServers: { alephgrid: { type: "http", url: mcp.url, headers: { Authorization: `Bearer ${mcp.token}` } } } }), { mode: 0o600 });
      env.ALEPHGRID_AGENT_TOKEN = mcp.token;
    }
    const command = agent.command[mode].replace(/\{(\w+)\}/g, (all, k) => (k in values ? quote(values[k]) : all));

    const out = new Output(agent.output);
    let err = "", stopped = null;
    const stop = (why) => { if (stopped) return; stopped = why; signal("SIGTERM"); force = setTimeout(() => signal("SIGKILL"), 5000); };
    const t = performance.now();
    // Its own process group, so that whatever it starts is stopped with it.
    child = spawn("/bin/sh", ["-c", command], { cwd: work, env, detached: true, stdio: ["pipe", "pipe", "pipe"] });
    child.stdin.on("error", () => { /* it does not read its input */ });
    child.stdin.end(prompt);
    timer = setTimeout(() => stop("out of time"), limits.seconds * 1000);
    const over = () => { const u = out.usage(); return u && (u.total_tokens > limits.tokens || (knownCost(u, agent.price) ?? 0) > limits.cost); };
    const dec = new StringDecoder("utf8"), decErr = new StringDecoder("utf8");
    child.stdout.on("data", (d) => { out.add(dec.write(d)); if (over()) stop("over the cap"); });
    child.stderr.on("data", (d) => { err += decErr.write(d); });
    const code = await new Promise((resolve, reject) => { child.once("error", reject); child.once("close", (c, s) => resolve(c ?? s)); });
    const seconds = (performance.now() - t) / 1000;
    clearTimeout(timer); clearTimeout(force);
    signal("SIGKILL"); // anything it left running in its group
    child = null;

    const reply = out.end();
    const status = stopped ?? (over() ? "over the cap" : code === 0 ? "finished" : "failed");
    const flags = [];
    for (const { f, s } of stamps) { const n = statSync(f); if (n.size !== s.size || n.mtimeMs !== s.mtimeMs) throw new Error(`the agent changed ${f}; run "prepare" again`); }
    if (forbidden.some((w) => out.text.includes(w) || err.includes(w))) flags.push("its output names a file of the benchmark that it should not know");
    const hide = hider(secretWords, mcp?.token);
    mkdirSync(rawDir, { recursive: true });
    writeFileSync(join(rawDir, "stdout.txt"), hide(out.text));
    writeFileSync(join(rawDir, "stderr.txt"), hide(err));
    return { status, exit: code, seconds: Math.round(seconds * 1000) / 1000, usage: out.usage(), usage_complete: out.complete, answer: status === "finished" ? hide(readAnswer(reply)) : undefined, flags };
  } finally {
    clearTimeout(timer); clearTimeout(force);
    if (child) signal("SIGKILL");
    process.off("exit", interrupted);
    rmSync(root, { recursive: true, force: true });
  }
}
