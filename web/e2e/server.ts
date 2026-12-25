import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { Agent, setGlobalDispatcher } from "undici";

// One keep-alive HTTP client for the whole test process: every fetch (the fixture's and the
// specs') reuses a few pooled connections instead of opening and closing one per request,
// which left thousands of sockets in TIME_WAIT and exhausted the machine's local ports.
setGlobalDispatcher(new Agent({ connections: 8, keepAliveTimeout: 30_000, keepAliveMaxTimeout: 60_000 }));

// Every server this process started, so none outlives it (a crashed or timed-out worker
// included).
const live = new Set<ChildProcess>();
const killAll = () => { for (const p of live) { try { p.kill("SIGKILL"); } catch { /* gone */ } } live.clear(); };
process.once("exit", killAll);
for (const sig of ["SIGINT", "SIGTERM"] as const) process.once(sig, () => { killAll(); process.exit(130); });

const BIN = process.env.ALEPHGRID_BIN ?? resolve(fileURLToPath(new URL(".", import.meta.url)), "../../target/debug/alephgrid");

async function freePort(): Promise<number> {
  return new Promise((ok) => {
    const s = createServer();
    s.listen(0, "127.0.0.1", () => {
      const port = (s.address() as { port: number }).port;
      s.close(() => ok(port));
    });
  });
}

/** One `alephgrid` process on a private data directory; can be killed and restarted. */
export class Server {
  dataDir = mkdtempSync(join(tmpdir(), "alephgrid-e2e-"));
  port = 0;
  private proc: ChildProcess | null = null;

  /** Where this server's own launch page leads: an address with a ticket, used once. */
  launchUrl(): string {
    const page = execFileSync(BIN, ["open", "--data-dir", this.dataDir, "--print"], { encoding: "utf8" }).trim();
    return readFileSync(page, "utf8").match(/href="([^"]+)"/)![1].replaceAll("&amp;", "&");
  }

  /** What the server printed on its console (the setup code, for instance). */
  output = "";

  /** `extraArgs` are added to the command line of every start; `env` to its environment. Without
   *  `trusted` only a browser opened with `launchUrl()` can make changes, as for a person. */
  constructor(private extraArgs: string[] = [], private env: Record<string, string> = {}, private trusted = true) {}

  get url(): string {
    return `http://127.0.0.1:${this.port}`;
  }

  async start(): Promise<void> {
    if (!this.port) this.port = await freePort();
    // No shutdown grace: a stop or teardown ends the server at once, never lingers.
    const grace = this.extraArgs.includes("--shutdown-grace") ? [] : ["--shutdown-grace", "0"];
    this.proc = spawn(BIN, ["--data-dir", this.dataDir, "--port", String(this.port), "--threads", "2", "--sheet-copy-rows", "1000", "--no-browser", ...grace,
      // Scripted browsers have no launch ticket; the local-session gate has its own Rust tests.
      // A server as a person starts it (not trusted) has the features of a normal start: none.
      ...(this.extraArgs.includes("--features") || !this.trusted ? [] : ["--features", "all"]),
      ...(this.extraArgs.includes("accounts") || !this.trusted ? [] : ["--unsafe-trust-loopback"]), ...this.extraArgs],
      { stdio: ["ignore", "pipe", "ignore"], env: { ...process.env, ...this.env } });
    const child = this.proc;
    live.add(child);
    child.once("exit", () => live.delete(child));
    this.proc.stdout?.on("data", (d: Buffer) => { this.output = (this.output + d.toString()).slice(-16_384); });
    const deadline = Date.now() + 30_000;
    for (;;) {
      try {
        const r = await fetch(`${this.url}/api/config`, { signal: AbortSignal.timeout(2_000) });
        if (r.ok) return;
      } catch { /* not up yet */ }
      if (Date.now() > deadline) throw new Error(`server did not start (${BIN})`);
      await new Promise((r) => setTimeout(r, 50));
    }
  }

  /** Stop the process: SIGTERM (graceful) or SIGKILL (crash). */
  async stop(signal: "SIGTERM" | "SIGKILL" = "SIGTERM"): Promise<void> {
    const p = this.proc;
    if (!p || p.exitCode !== null) return;
    const exited = new Promise((r) => p.once("exit", r));
    p.kill(signal);
    // A graceful stop that does not finish in 5 s becomes a kill: teardown never lingers.
    const escalate = signal === "SIGTERM" ? setTimeout(() => { try { p.kill("SIGKILL"); } catch { /* gone */ } }, 5_000) : null;
    await exited;
    if (escalate) clearTimeout(escalate);
    live.delete(p);
    this.proc = null;
  }

  async dispose(): Promise<void> {
    await this.stop("SIGKILL");
    rmSync(this.dataDir, { recursive: true, force: true });
  }

  async api<T = any>(path: string, init?: RequestInit): Promise<T> {
    const r = await fetch(this.url + path, init);
    if (!r.ok) throw new Error(`${path}: ${r.status} ${await r.text()}`);
    return (r.status === 204 ? undefined : r.json()) as T;
  }

  /** Create a workbook through the API; returns its id. */
  async createWorkbook(name: string): Promise<string> {
    return (await this.api<{ id: string }>("/api/workbooks", {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name }),
    })).id;
  }

  /** A minimal WebSocket client for one workbook (Node's global WebSocket). */
  async connect(workbook: string): Promise<WsClient> {
    const ws = new WebSocket(`ws://127.0.0.1:${this.port}/ws/${workbook}`);
    const pending = new Map<number, { ok: (v: any) => void; fail: (e: Error) => void }>();
    let next = 1;
    ws.onmessage = (m) => {
      const msg = JSON.parse(String(m.data));
      if (msg.event) return;
      const p = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.ok) p?.ok(msg.result);
      else p?.fail(new Error(msg.error));
    };
    await new Promise<void>((ok, fail) => {
      ws.onopen = () => ok();
      ws.onerror = () => fail(new Error("websocket failed"));
    });
    return {
      call: (op, params = {}) => new Promise((ok, fail) => {
        const id = next++;
        pending.set(id, { ok, fail });
        ws.send(JSON.stringify({ id, op, ...params }));
      }),
      close: () => ws.close(),
    };
  }

  async exportCsv(workbook: string, spec: unknown): Promise<string> {
    const q = new URLSearchParams({ spec: JSON.stringify(spec), format: "csv" });
    const r = await fetch(`${this.url}/api/workbooks/${workbook}/export?${q}`);
    if (!r.ok) throw new Error(await r.text());
    return r.text();
  }
}

export type WsClient = {
  call<T = any>(op: string, params?: Record<string, unknown>): Promise<T>;
  close(): void;
};

/** Run a command from the workbook's menu bar (File, Edit, View, Insert, Format, Sheet, Formulas, Data, Tools, Help). */
export async function menuCommand(page: import("@playwright/test").Page, menu: string, item: string | RegExp): Promise<void> {
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: menu, exact: true }).click();
  await (await menuItem(page, item)).click();
}

/** An item of the menu that is open now, which may stand in one of its submenus: that one is opened. */
export async function menuItem(page: import("@playwright/test").Page, item: string | RegExp): Promise<import("@playwright/test").Locator> {
  const top = page.locator(".menu:not(.menu-side)"), side = page.locator(".menu-side");
  // A command that can be on or off (Page-break preview) is a menuitemcheckbox, one of a set a menuitemradio.
  const named = (menu: import("@playwright/test").Locator) => menu.getByRole("menuitem", { name: item }).or(menu.getByRole("menuitemradio", { name: item })).or(menu.getByRole("menuitemcheckbox", { name: item }));
  await top.waitFor();
  if (await named(top).count()) return named(top);
  for (const more of await top.locator('[aria-haspopup="menu"]:not([aria-disabled="true"])').all()) {
    await more.focus();
    await page.keyboard.press("ArrowRight");
    await side.waitFor();
    if (await named(side).count()) return named(side);
    await page.keyboard.press("ArrowLeft");
    await side.waitFor({ state: "detached" });
  }
  // Not there: the caller's wait says so.
  return named(top);
}

/** Press a tool that stands in the panel behind "More tools" (Explorer, Find, Names, SQL, Export). */
export async function moreTool(page: import("@playwright/test").Page, name: string): Promise<void> {
  await page.getByRole("button", { name: "More tools", exact: true }).click();
  await page.getByRole("group", { name: "More tools" }).getByRole("button", { name, exact: true }).click();
}

/** Select a cell, range or name through Edit > Go to…. */
export async function goToCell(page: import("@playwright/test").Page, target: string): Promise<void> {
  // A menu says what can be done when it opens: the sheet is there first.
  await page.getByRole("grid", { name: /^Sheet / }).waitFor();
  // Before a sheet is open the command is off, and an open menu does not change.
  await page.locator(".cell-ref").filter({ hasText: /\S/ }).first().waitFor();
  await menuCommand(page, "Edit", /^Go to…/);
  const box = page.getByRole("dialog", { name: "Go to" }).getByLabel("Cell, range or name");
  await box.fill(target);
  await box.press("Enter");
}

/** Bring files into the open workbook through Get data; returns the dialog with the preview. */
export async function getFile(page: import("@playwright/test").Page, files: Parameters<import("@playwright/test").Locator["setInputFiles"]>[0]): Promise<import("@playwright/test").Locator> {
  await page.getByRole("button", { name: "Get data", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await dialog.locator('input[type="file"]').setInputFiles(files);
  return dialog;
}

/** Choose the option shown as `option` in one dropdown. */
export async function choose(box: import("@playwright/test").Locator, option: string | RegExp): Promise<void> {
  await box.click();
  await box.page().getByRole("listbox").getByRole("option", typeof option === "string" ? { name: option, exact: true } : { name: option }).click();
}

/** Choose from a dropdown (shell/dropdown.ts `selectBox`) by its label. */
export async function pick(scope: import("@playwright/test").Locator, label: string, option: string): Promise<void> {
  await scope.getByRole("combobox", { name: label, exact: true }).click();
  await scope.page().getByRole("option", { name: option, exact: true }).click();
}

/** Open the Custom functions panel of the workbook on the page. */
export async function openFunctions(page: import("@playwright/test").Page): Promise<import("@playwright/test").Locator> {
  await page.getByRole("button", { name: "Custom functions", exact: true }).click();
  const panel = page.getByRole("complementary", { name: "Custom functions" });
  await panel.waitFor();
  return panel;
}

/** Filter the open Table by a condition, through the dialog of the toolbar's Filter. */
export async function filterBy(page: import("@playwright/test").Page, column: string, condition: string, value: string): Promise<void> {
  await page.getByRole("button", { name: "Filter", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Filter rows" });
  await pick(dialog, "Column", column);
  await pick(dialog, "Condition", condition);
  await dialog.getByLabel("Value").fill(value);
  await dialog.getByRole("button", { name: "Apply filter" }).click();
  await dialog.waitFor({ state: "hidden" });
}
