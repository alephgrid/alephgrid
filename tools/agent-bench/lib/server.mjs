// Starts and stops one Alephgrid server on 127.0.0.1, and talks to it as its owner.

import { spawn } from "node:child_process";
import { closeSync, createReadStream, createWriteStream, mkdirSync, openSync, readdirSync, readFileSync, statSync } from "node:fs";
import http from "node:http";
import net from "node:net";
import { join } from "node:path";
import { pipeline } from "node:stream/promises";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** The environment without anything that sets Alephgrid up or names it. */
export const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith("ALEPHGRID_")));

function inUse(port) {
  return new Promise((resolve) => {
    const s = net.connect({ host: "127.0.0.1", port });
    s.once("connect", () => { s.destroy(); resolve(true); });
    s.once("error", () => resolve(false));
  });
}

export class Server {
  static async start({ bin, dataDir, port, memory, log }) {
    if (await inUse(port)) throw new Error(`port ${port} is in use; choose another with --port`);
    mkdirSync(dataDir, { recursive: true, mode: 0o700 });
    const out = openSync(log, "a", 0o600);
    const args = ["--data-dir", dataDir, "--host", "127.0.0.1", "--port", String(port), "--memory-budget", memory, "--no-browser", "--no-assistant"];
    const child = spawn(bin, args, { stdio: ["ignore", out, out], env: cleanEnv() });
    closeSync(out);
    const s = new Server();
    Object.assign(s, { child, port, dataDir, url: `http://127.0.0.1:${port}` });
    let failed = null;
    child.once("error", (e) => { failed = e; });
    const until = Date.now() + 120_000;
    for (;;) {
      if (failed) throw failed;
      if (child.exitCode !== null || child.signalCode) throw new Error(`the server stopped at its start; see ${log}`);
      if (Date.now() > until) { await s.stop(); throw new Error(`the server was not ready within two minutes; see ${log}`); }
      try { if ((await fetch(`${s.url}/readyz`)).ok) break; } catch { /* not up yet */ }
      await sleep(100);
    }
    console.error(`server started: process ${child.pid}, port ${port}`);
    try { await s.signIn(); } catch (e) { await s.stop(); throw e; }
    return s;
  }

  /** Uses the launch page the server wrote for its owner's browser. The secret stays in memory. */
  async signIn() {
    const run = join(this.dataDir, ".control", "run");
    let page;
    for (let i = 0; i < 50 && !page; i++) {
      page = readdirSync(run).find((f) => f.startsWith("open-") && f.endsWith(".html"));
      if (!page) await sleep(100);
    }
    const ticket = page && /#launch=([^"&]+)"/.exec(readFileSync(join(run, page), "utf8"))?.[1];
    if (!ticket) throw new Error("the server wrote no launch page");
    this.headers = {};
    const got = await this.json("POST", "/api/auth/local/redeem", { ticket });
    this.headers = { [got.header]: got.secret };
    this.subprotocol = got.subprotocol + got.secret;
  }

  async request(method, path, init = {}) {
    const r = await fetch(this.url + path, { method, ...init, headers: { origin: this.url, ...this.headers, ...init.headers } });
    if (!r.ok) throw new Error(`${method} ${path.split("?")[0]}: ${r.status} ${(await r.text()).slice(0, 300)}`);
    return r;
  }

  async json(method, path, body) {
    const r = await this.request(method, path, body === undefined ? {} : { headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    const text = await r.text();
    return text ? JSON.parse(text) : null;
  }

  /** A request that may take many minutes. `fetch` gives up after five. */
  long(method, path, headers = {}, file = null) {
    return new Promise((resolve, reject) => {
      const r = http.request(this.url + path, { method, headers: { origin: this.url, ...this.headers, ...headers } }, async (res) => {
        if (res.statusCode < 300) return resolve(res);
        let text = "";
        for await (const d of res) text += d;
        reject(new Error(`${method} ${path.split("?")[0]}: ${res.statusCode} ${text.slice(0, 300)}`));
      });
      r.once("error", reject);
      if (file) createReadStream(file).once("error", reject).pipe(r); else r.end();
    });
  }

  async importFile(name, file, filename, table) {
    const wb = await this.json("POST", "/api/workbooks", { name });
    const res = await this.long("POST", `/api/workbooks/${wb.id}/import?filename=${filename}&table=${table}`,
      { "content-type": "application/octet-stream", "content-length": String(statSync(file).size) }, file);
    for await (const _ of res); // read to the end
    return wb.id;
  }

  async exportParquet(workbook, table, file) {
    await pipeline(await this.long("GET", `/api/workbooks/${workbook}/export?format=parquet&spec=${encodeURIComponent(JSON.stringify({ table }))}`), createWriteStream(file));
  }

  /** A connection of the browser's protocol, for read-only SQL that does not go through MCP. */
  async sql(workbook) {
    const ws = new WebSocket(`${this.url.replace("http", "ws")}/ws/${workbook}`, [this.subprotocol]);
    await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = () => reject(new Error("no WebSocket connection to the server")); });
    let id = 0;
    const waiting = new Map();
    ws.onmessage = (m) => {
      const d = JSON.parse(m.data);
      if (d.event || !waiting.has(d.id)) return;
      const w = waiting.get(d.id);
      waiting.delete(d.id);
      if (d.ok) w.resolve(d.result); else w.reject(new Error(typeof d.error === "string" ? d.error : JSON.stringify(d.error)));
    };
    ws.onclose = () => { for (const w of waiting.values()) w.reject(new Error("the server closed the connection")); };
    const query = async (sql) => {
      const r = await new Promise((resolve, reject) => { waiting.set(++id, { resolve, reject }); ws.send(JSON.stringify({ id, op: "query", sql })); });
      return { columns: r.columns.map((c) => c.name), rows: r.rows };
    };
    return { query, close: () => ws.close() };
  }

  /** A new agent connection that only reads this workbook. */
  async connect(workbook, name) {
    const made = await this.json("POST", "/api/agents", { name, workbooks: [workbook], days: 1, scopes: ["read"] });
    return { id: made.connection.id, token: made.secret };
  }

  /** What the server saw of a connection; then ends it. */
  async disconnect(id) {
    const [activity, usage] = [await this.json("GET", `/api/agents/${id}/activity`), await this.json("GET", `/api/agents/${id}/usage`)];
    await this.request("DELETE", `/api/agents/${id}`);
    return { tool_calls: activity.length, tools: activity.map((a) => a.tool).reverse(), failed_calls: activity.filter((a) => !a.ok).length, rows_read: usage.rows, bytes_read: usage.bytes };
  }

  async rssMb() {
    const p = spawn("ps", ["-o", "rss=", "-p", String(this.child.pid)], { stdio: ["ignore", "pipe", "ignore"] });
    let text = "";
    for await (const d of p.stdout) text += d;
    return Math.round(Number(text) / 1024);
  }

  async stop() {
    const { child } = this;
    if (child.exitCode === null && !child.signalCode) {
      const gone = new Promise((r) => child.once("exit", r));
      child.kill("SIGTERM");
      const force = setTimeout(() => child.kill("SIGKILL"), 60_000);
      await gone;
      clearTimeout(force);
    }
    console.error(`server stopped: process ${child.pid}`);
  }
}
