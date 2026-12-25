// The built-in assistant, with a program in this file in place of the provider: a key, a question,
// a change that waits, the switch, and a query from a question. Needs a debug build of the
// server (only that one takes a stand-in).

import { createServer, type Server as Http } from "node:http";
import type { AddressInfo } from "node:net";
import { expect, test, type Page } from "@playwright/test";
import { Server } from "./server";

type Block = { type: "text"; text: string } | { type: "tool_use"; id: string; name: string; input: Record<string, unknown> };
const KEY = "sk-ant-fake-0123456789-WXYZ";
const plays: Block[][] = [];
const asks: string[] = [];
let http: Http, server: Server;

test.beforeAll(async () => {
  http = createServer((req, res) => {
    let body = "";
    req.on("data", (d) => { body += d; });
    req.on("end", () => {
      asks.push(body);
      const say = plays.shift() ?? [{ type: "text", text: "Nothing to say." }];
      const ev = (o: { type: string } & Record<string, unknown>) => res.write(`event: ${o.type}\ndata: ${JSON.stringify(o)}\n\n`);
      res.writeHead(200, { "content-type": "text/event-stream" });
      ev({ type: "message_start", message: { usage: { input_tokens: 10, output_tokens: 1 } } });
      say.forEach((c, index) => {
        ev({ type: "content_block_start", index, content_block: c.type === "text" ? { type: "text", text: "" } : { ...c, input: {} } });
        ev({ type: "content_block_delta", index, delta: c.type === "text" ? { type: "text_delta", text: c.text } : { type: "input_json_delta", partial_json: JSON.stringify(c.input) } });
        ev({ type: "content_block_stop", index });
      });
      ev({ type: "message_delta", delta: { stop_reason: say.some((c) => c.type === "tool_use") ? "tool_use" : "end_turn" }, usage: { output_tokens: 5 } });
      ev({ type: "message_stop" });
      res.end();
    });
  });
  await new Promise<void>((ok) => http.listen(0, "127.0.0.1", ok));
  server = new Server([], { ALEPHGRID_ASSISTANT_STAND_IN: String((http.address() as AddressInfo).port) }, false);
  await server.start();
});
test.afterAll(async () => { await server.dispose(); http.close(); });

async function open(page: Page, name: string): Promise<void> {
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(server.launchUrl());
  await expect(page.locator(".hm-tile")).toHaveCount(4);
  const id = await page.evaluate(async (name) => {
    const headers = { "X-Alephgrid-Local": localStorage.getItem("ag.local") ?? "", "X-Alephgrid-CSRF": "1" };
    const { id } = await (await fetch("/api/workbooks", { method: "POST", headers: { ...headers, "Content-Type": "application/json" }, body: JSON.stringify({ name }) })).json();
    const csv = `id,region,quantity\n${Array.from({ length: 50 }, (_, i) => `${i + 1},${i % 2 ? "north" : "south"},${i % 7}`).join("\n")}\n`;
    const r = await fetch(`/api/workbooks/${id}/import?filename=orders.csv`, { method: "POST", headers, body: csv });
    if (!r.ok) throw new Error(await r.text());
    return id as string;
  }, name);
  await page.goto(`${server.url}/w/${id}`);
  await expect(page.locator(".toolbar[data-open]")).toBeVisible();
}

test("a key, a question, a change that waits, and the switch", async ({ page }) => {
  await open(page, "Assistant");
  await page.locator(".ask-pill").click();
  const panel = page.getByRole("complementary", { name: "Agent" });
  await expect(panel).toContainText("Nothing is sent before that.");
  await panel.getByRole("button", { name: "Add your key…" }).click();
  const field = page.locator("input[name=assistant-key]");
  await field.fill("hunter2");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByRole("dialog")).toContainText("This is not an Anthropic API key");
  await field.fill(KEY);
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel).toContainText("ending in WXYZ");
  await expect(panel.locator(".chat-examples button")).toHaveCount(3);
  expect(asks).toHaveLength(0);

  plays.push([{ type: "text", text: "Read ![x](http://127.0.0.1:9/a) and orders!A1:B2." }]);
  await panel.getByLabel("Message to the assistant").fill("What is here?");
  await page.keyboard.press("Enter");
  await expect(panel.getByRole("button", { name: "orders!A1:B2" })).toBeVisible();
  await expect(panel.locator(".chat-answer img, .chat-answer a")).toHaveCount(0);
  // The words are there before the turn ends, and nothing is sent until it has.
  await expect(panel.getByRole("button", { name: "Send", exact: true })).toBeVisible();

  plays.push([{ type: "tool_use", id: "t1", name: "delete_rows", input: { table: "orders", rows: "2:4", label: "Remove three orders" } }], [{ type: "text", text: "It waits for you." }]);
  await panel.getByLabel("Message to the assistant").fill("Remove the first three");
  await page.keyboard.press("Enter");
  await expect(panel.getByRole("button", { name: "Waits for your decision" })).toBeVisible();
  await panel.getByRole("button", { name: "Keep rows" }).click();
  await expect(panel.locator(".chat-step").last()).toContainText("You kept the 3 rows");
  await expect(panel.getByText("Working")).toHaveCount(0);
  await page.reload();
  await expect(panel.locator(".chat-person")).toHaveCount(2);

  const before = asks.length;
  await panel.getByRole("button", { name: /More|options/i }).first().click();
  await page.getByRole("menuitem", { name: "Turn off in this workbook" }).click();
  await expect(panel).toContainText("The assistant is off in this workbook");
  await expect(panel.getByLabel("Message to the assistant")).toBeHidden();
  await panel.getByRole("button", { name: "Turn on" }).click();
  await expect(panel.getByLabel("Message to the assistant")).toBeVisible();
  expect(asks).toHaveLength(before);
  expect(asks.join("")).not.toContain(KEY);
});

test("a question becomes a query that runs only when Run is pressed", async ({ page }) => {
  await open(page, "Ask SQL");
  await page.keyboard.press("ControlOrMeta+Shift+k");
  await page.keyboard.type("Open SQL");
  await page.keyboard.press("Enter");
  const question = page.getByLabel("What the query should answer");
  await expect(page.locator(".sql-ask .btn").first()).toBeVisible();
  // The key of the test before this one is still there; run alone, this one saves it first.
  if (!(await question.isVisible())) {
    await page.locator(".sql-ask .btn").click();
    await page.locator("input[name=assistant-key]").fill(KEY);
    await page.getByRole("button", { name: "Save", exact: true }).click();
  }
  plays.push([{ type: "text", text: "```sql\nSELECT region, count(*) AS n FROM orders GROUP BY 1\n```" }]);
  await question.fill("Orders per region");
  await page.keyboard.press("Enter");
  await expect(page.locator(".sql-editor")).toHaveValue(/count\(\*\) AS n/);
  await expect(page.locator(".sql-ask-said")).toContainText("press Run");
  await expect(page.locator(".sql-results")).toContainText("Run a query");
  await page.getByRole("button", { name: "Run", exact: true }).click();
  await expect(page.locator(".sql-results tbody tr")).toHaveCount(2);

  // A statement that changes data never reaches the editor.
  plays.push([{ type: "text", text: "```sql\nDELETE FROM orders\n```" }]);
  await question.fill("Delete everything");
  await page.keyboard.press("Enter");
  await expect(page.locator(".sql-ask-said")).toContainText("only read");
  await expect(page.locator(".sql-editor")).toHaveValue(/count\(\*\) AS n/);
});
