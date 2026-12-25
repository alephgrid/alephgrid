// The agent panel of a local workbook, with a scripted MCP client as the agent: connecting, the
// feed, decisions, Stop, the setting, undo, and the marks and words around the grid.

import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { Server } from "./server";

const server = new Server([], {}, false);
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

type Reply = { status?: string; reason?: string; error?: string; rows?: unknown[][] };
let calls = 0;
const agent = (workbook: string, key: string) => async (name: string, args: Record<string, unknown> = {}): Promise<Reply> => {
  const n = ++calls;
  const r = await fetch(`${server.url}/mcp`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${key}` },
    body: JSON.stringify({ jsonrpc: "2.0", id: n, method: "tools/call", params: { name, arguments: { workbook, ...(args.label ? { operation_id: `op-${n}` } : {}), ...args } } }) });
  return ((await r.json()) as { result: { structuredContent: Reply } }).result.structuredContent;
};
const cells = (rows: number, columns: number, value: (r: number, c: number) => number) =>
  Array.from({ length: rows }, (_, r) => Array.from({ length: columns }, (_, c) => value(r, c)));

const http = <T>(page: Page, method: string, path: string, body: string, json = true): Promise<T> => page.evaluate(async ({ method, path, body, json }) => {
  const r = await fetch(path, { method, body, headers: { "X-Alephgrid-Local": localStorage.getItem("ag.local") ?? "", "X-Alephgrid-CSRF": "1", ...(json ? { "Content-Type": "application/json" } : {}) } });
  if (!r.ok) throw new Error(await r.text());
  return r.json();
}, { method, path, body, json }) as Promise<T>;

/** A workbook with a Table of 50 orders, open in the page. */
async function open(page: Page, name: string): Promise<string> {
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(server.launchUrl());
  await expect(page.locator(".hm-tile")).toHaveCount(4);
  const { id } = await http<{ id: string }>(page, "POST", "/api/workbooks", JSON.stringify({ name }));
  const csv = `id,region,quantity\n${Array.from({ length: 50 }, (_, i) => `${i + 1},${i % 2 ? "north" : "south"},${i % 7}`).join("\n")}\n`;
  await http(page, "POST", `/api/workbooks/${id}/import?filename=orders.csv`, csv, false);
  await page.goto(`${server.url}/w/${id}`);
  await expect(page.locator(".toolbar[data-open]")).toBeVisible();
  return id;
}

/** The same with an agent that has called once, and its panel open. */
async function withAgent(page: Page, name: string) {
  const id = await open(page, name);
  const { secret } = await http<{ secret: string }>(page, "POST", "/api/agents", JSON.stringify({ name: "Claude Code", days: 7, scopes: ["read", "propose"], workbooks: [id] }));
  const call = agent(id, secret);
  await call("describe_workbook");
  await expect(page.locator(".agent-pill")).toHaveText("Claude Code");
  await page.locator(".agent-pill").click();
  const panel = page.getByRole("complementary", { name: "Agent" });
  await expect(panel).toBeVisible();
  return { id, call, panel, card: (title: string) => panel.getByRole("region", { name: `Needs your decision: ${title}` }) };
}

const goTo = async (page: Page, address: string) => {
  await page.locator(".cell-ref").click();
  await page.locator(".name-input").fill(address);
  await page.keyboard.press("Enter");
};

test("the popover makes a key, and says when the agent has called", async ({ page }) => {
  const id = await open(page, "Connect");
  const pill = page.locator(".agent-pill");
  await expect(pill).toHaveText("Connect agent");
  await pill.click();
  const box = page.getByRole("dialog", { name: "Connect your agent" });
  for (const name of ["Claude Code", "Claude Desktop", "ChatGPT", "Gemini", "Other"]) await expect(box.getByRole("button", { name, exact: true })).toBeVisible();
  await expect(box).toContainText("Small changes apply at once and can be undone.");
  await box.getByRole("button", { name: "Read only" }).click();
  await expect(box).toContainText("It can read, and change nothing.");
  await box.getByRole("button", { name: "Read and edit" }).click();
  // On this computer the page does not promise what ChatGPT on the web cannot do.
  await box.getByRole("button", { name: "ChatGPT" }).click();
  await expect(box).toContainText("cannot reach this computer");
  await box.getByRole("button", { name: "Claude Code", exact: true }).click();
  await box.getByRole("button", { name: "Create key" }).click();
  await expect(box.locator(".connect-code")).toContainText(`${server.url}/mcp`);
  await expect(box.locator(".connect-state")).toHaveText("Not connected yet");
  const key = /Bearer (agc_[^"]+)"/.exec(await box.locator(".connect-code").innerText().then((t) => t.replace(/\n/g, "")))![1];
  await agent(id, key)("describe_workbook");
  await expect(box.locator(".connect-done").getByRole("heading", { name: "Claude Code is connected" })).toBeVisible();
  await expect(pill).toHaveText("Claude Code");
  await page.keyboard.press("Escape");
  await expect(box).toHaveCount(0);
  await expect(pill).toBeFocused();
});

test("small changes show in the feed and the grid, and are undone from the panel or with the keyboard", async ({ page }) => {
  const { call, panel } = await withAgent(page, "Feed");
  await expect(panel).toContainText("Nothing changed yet");
  expect((await call("write_cells", { sheet: "orders", start: "G2", values: [["Total", 7]], label: "Write a small total" })).status).toBe("applied");
  const step = panel.locator(".agent-step", { hasText: "Write a small total" });
  await expect(step).toContainText("G2:H2");
  await expect(page.locator(".workbook-body > [role=status]")).toContainText("Change applied");
  // The open sheet shows the marks themselves: its tab says so in words.
  await expect(page.getByRole("tab", { name: /changed by an agent/ })).toHaveCount(1);

  await test.step("the marked cell says who changed it, until a person edits it", async () => {
    await goTo(page, "H2");
    await expect(page.locator(".grid-host [aria-label*='Changed by Claude Code']")).toHaveCount(1);
    await page.keyboard.type("8");
    await page.keyboard.press("Enter");
    await page.keyboard.press("ArrowUp");
    await expect(page.locator(".grid-host [aria-label^='H2']")).toHaveCount(1);
    await expect(page.locator(".grid-host [aria-label*='Changed by Claude Code']")).toHaveCount(0);
  });

  await test.step("clicking a step selects its cells", async () => {
    await call("write_cells", { sheet: "orders", start: "G5", values: [[1, 2]], label: "Second step" });
    await panel.getByRole("button", { name: /^Second step/ }).click();
    await expect(page.locator(".cell-ref")).toHaveText("G5:H5");
  });

  await test.step("the undo key names the agent's change and offers it again", async () => {
    await page.keyboard.press("ControlOrMeta+z");
    const toast = page.locator(".toast");
    await expect(toast).toContainText("Undid Claude Code’s change: Second step");
    await expect(panel.locator(".agent-step.undone")).toContainText("Second step");
    await toast.getByRole("button", { name: "Redo" }).click();
    await expect(toast).toContainText("Redid Claude Code’s change: Second step");
    // On a phone the panel lies along the bottom, and the message stands over the grid above it.
    const size = page.viewportSize()!;
    await page.setViewportSize({ width: 390, height: 844 });
    await expect.poll(async () => { const t = await toast.boundingBox(), p = await panel.boundingBox(); return !!t && !!p && t.y + t.height <= p.y; }).toBe(true);
    await page.setViewportSize(size);
    await expect(panel.locator(".agent-step.undone")).toHaveCount(0);
  });

  await panel.getByRole("button", { name: "Undo: Second step" }).click();
  await expect(panel.locator(".agent-step.undone")).toContainText("Second step");
  await panel.getByRole("button", { name: "Clear marks" }).click();
  await expect(page.getByRole("tab", { name: /changed by an agent/ })).toHaveCount(0);
});

test("a person decides what waits, in words that name the act", async ({ page }) => {
  const { call, panel, card } = await withAgent(page, "Decide");
  await call("write_cells", { sheet: "orders", start: "G1", values: cells(300, 5, (r, c) => r + c), label: "Fill estimates" });
  const overwrite = await call("write_cells", { sheet: "orders", start: "G1", values: cells(300, 5, () => 7), label: "Set estimates to 7" });
  expect(overwrite.status).toBe("waiting");
  await expect(page.locator(".agent-pill")).toContainText("needs you");
  // Five of the 1,500 cells hold a 7 already.
  const change = card("Overwrites 1,495 cells in orders!G1:K300");
  await expect(change).toContainText("Claude Code says: “Set estimates to 7”");
  await expect(change).toContainText("You can undo this from Changes.");
  await change.getByRole("button", { name: /^Show in sheet/ }).click();
  await expect(change.getByRole("button", { name: "Take the outline away" })).toBeVisible();
  await change.getByRole("button", { name: "Overwrite 1,495 cells" }).click();
  await expect(change).toHaveCount(0);
  await expect(page.locator(".toast")).toContainText("Overwrote 1,495 cells");
  await expect(panel.locator(".agent-step").first()).toContainText("Set estimates to 7");

  await call("delete_rows", { table: "orders", rows: "2:4", label: "Delete three orders" });
  const rows = card("Deletes 3 rows of orders");
  await expect(rows).toContainText("Claude Code says: “Delete three orders”");
  await expect(rows).toContainText("Deletions always wait for you.");
  await expect(rows.locator("tbody tr")).toHaveCount(3);
  const axe = await new AxeBuilder({ page }).include(".agent-panel").analyze();
  expect(axe.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id)).toEqual([]);
  await test.step("in a sorted Table the card gives no row numbers, and the outline follows the rows", async () => {
    await expect(rows).toContainText("Rows 2 to 4.");
    await goTo(page, "A3");
    await page.keyboard.press("Alt+ArrowDown");
    await page.getByRole("button", { name: /Largest to smallest/ }).click();
    await expect(rows).toContainText("orders is sorted or filtered");
    await expect(rows).not.toContainText("Rows 2 to 4");
  });
  await rows.getByRole("button", { name: "Keep rows" }).click();
  await expect(rows).toHaveCount(0);
  await expect(page.locator(".row-count-text")).toHaveText("50 rows");

  await test.step("cells that moved since are not overwritten", async () => {
    await call("write_cells", { sheet: "orders", start: "G1", values: cells(300, 5, () => 9), label: "Set estimates to 9" });
    const again = card("Overwrites 1,500 cells in orders!G1:K300");
    await expect(again).toBeVisible();
    await goTo(page, "H2");
    await page.keyboard.type("123");
    await page.keyboard.press("Enter");
    // The edit is with the server before the person approves: the two go by different ways.
    await expect.poll(async () => (await call("read_range", { sheet: "orders", range: "H2" })).rows).toEqual([["123"]]);
    await again.getByRole("button", { name: "Overwrite 1,500 cells" }).click();
    await expect(panel.getByRole("region", { name: "Not applied: Overwrites 1,500 cells in orders!G1:K300" })).toContainText("Nothing was changed.");
  });
});

test("a closed panel does not hide a change that waits", async ({ page }) => {
  const { call, panel } = await withAgent(page, "Closed");
  await panel.press("Escape");
  await expect(panel).toHaveCount(0);
  await call("delete_columns", { table: "orders", column: "region", label: "Drop region" });
  await expect(page.locator(".toast")).toContainText("Claude Code needs your decision. Deletes ");
  await page.locator(".toast").getByRole("button", { name: "Open" }).click();
  await expect(panel.locator(".agent-ask", { hasText: "Drop region" }).getByRole("button", { name: "Delete column" })).toBeVisible();
});

test("Stop, Resume and the setting change what the agent may do", async ({ page }) => {
  const { call, panel, card } = await withAgent(page, "Stop");
  await panel.getByRole("button", { name: "Stop Claude Code" }).click();
  await expect(panel).toContainText("changes nothing until you resume it");
  expect((await call("write_cells", { sheet: "orders", start: "G2", values: [[1]], label: "While stopped" })).error).toContain("stopped");
  await panel.getByRole("button", { name: "Resume Claude Code" }).click();
  expect((await call("write_cells", { sheet: "orders", start: "G2", values: [[1]], label: "After resume" })).status).toBe("applied");
  // Stop is there while the agent works.
  await expect(panel.getByRole("button", { name: "Stop Claude Code" })).toBeVisible();

  await panel.getByRole("button", { name: "Change what agents may do here" }).click();
  await panel.getByRole("spinbutton").fill("5000");
  await panel.getByRole("button", { name: "Save" }).click();
  await expect(panel.getByRole("alert")).toContainText("from 0 to 1,000");
  await panel.getByRole("radio", { name: /Everything waits/ }).check();
  await panel.getByRole("button", { name: "Save" }).click();
  await expect(panel).toContainText("Every change waits for you");
  expect((await call("write_cells", { sheet: "orders", start: "G3", values: [[1]], label: "One cell" })).status).toBe("waiting");
  await expect(card("Fills 1 empty cell in orders!G3")).toContainText("In this workbook every change waits for you.");
});

test("the open setting keeps what was typed, and its message, while the agent works", async ({ page }) => {
  const { call, panel } = await withAgent(page, "Setting");
  const limit = panel.getByRole("spinbutton"), problem = panel.getByRole("alert");
  /** The agent writes a cell, and the panel has drawn the step. */
  const works = async (start: string, label: string) => {
    expect((await call("write_cells", { sheet: "orders", start, values: [[1]], label })).status).toBe("applied");
    await expect(panel.getByRole("button", { name: `Undo: ${label}` })).toBeVisible();
  };
  await panel.getByRole("button", { name: "Change what agents may do here" }).click();

  await limit.fill("");
  await works("G2", "While it is empty");
  await expect(limit).toHaveValue("");
  await expect(limit).toBeFocused();

  await limit.fill("5000");
  await panel.getByRole("button", { name: "Save" }).click();
  await expect(problem).toContainText("from 0 to 1,000");
  await works("G3", "While the message shows");
  await expect(problem).toContainText("from 0 to 1,000");
  await expect(limit).toHaveValue("5000");
  await expect(limit).toBeFocused();

  await limit.fill("20");
  await works("G4", "Before it is stored");
  await panel.getByRole("button", { name: "Save" }).click();
  await expect(panel).toContainText("up to 20 overwritten cells");
});

test("the panel is remembered for the workbook, with its width", async ({ page }) => {
  const { panel } = await withAgent(page, "Remember");
  const edge = panel.getByRole("separator", { name: "Resize the agent panel" });
  await edge.focus();
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("ArrowLeft");
  await expect(edge).toHaveAttribute("aria-valuenow", "380");
  await page.reload();
  await expect(panel).toBeVisible();
  await expect(edge).toHaveAttribute("aria-valuenow", "380");
  await page.locator(".agent-pill").click();
  await expect(panel).toHaveCount(0);
  await page.reload();
  await expect(page.locator(".agent-pill")).toHaveText("Claude Code");
  await expect(panel).toHaveCount(0);
});
