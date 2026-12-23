// M.07 in the browser: an owner creates a read-only agent connection for one workbook,
// copies the token with its setup instructions, an MCP client uses it, the activity is
// listed, and revoking ends access.

import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";
import { Server, choose } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("M.07: create an agent connection, see what the agent did, revoke it", async ({ page }) => {
  const wb = await server.createWorkbook("Agent book"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "t", sql: "SELECT i AS n FROM range(3) r(i)" });
  await server.createWorkbook("Not shared");
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(server.url);
  const general = page.getByRole("navigation", { name: "Spaces" }).getByRole("button", { name: /^General/ }).first();
  await general.click({ button: "right" });
  await page.getByRole("menuitem", { name: /^Agent connections/ }).click();
  const dialog = page.getByRole("dialog", { name: "Agent connections · General" });
  await expect(dialog).toContainText("model provider");
  await expect(dialog).toContainText("No agent connections yet.");
  await dialog.getByRole("textbox", { name: "Connection name" }).fill("Laptop agent");
  await choose(dialog.getByRole("combobox", { name: "Workbooks it may read" }), "Only these workbooks…");
  await dialog.getByRole("checkbox", { name: "Agent book" }).check();
  await dialog.getByRole("button", { name: "Create connection" }).click();
  const token = await dialog.getByRole("textbox", { name: "Token", exact: true }).inputValue();
  expect(token).toMatch(/^agc_/);
  await expect(dialog.getByRole("textbox", { name: "Claude Code" })).toHaveValue(new RegExp(`claude mcp add --transport http alephgrid ${server.url}/mcp`));
  await expect(dialog.getByRole("textbox", { name: /stdio clients/ })).toHaveValue(/"ALEPHGRID_AGENT_TOKEN"/);
  // A new connection reads and may propose changes (a person approves them); it never writes.
  await expect(dialog.getByRole("row")).toContainText("reads and proposes changes to Agent book");
  const axe = await new AxeBuilder({ page }).include(".agents-dialog").analyze();
  expect(axe.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id)).toEqual([]);

  // An MCP client uses it: only the shared workbook is there.
  const call = async (name: string, args: unknown) => {
    const r = await fetch(`${server.url}/mcp`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }) });
    return { status: r.status, body: r.status === 200 ? await r.json() : null };
  };
  const list = await call("list_workbooks", {});
  expect(list.body.result.structuredContent.workbooks.map((w: { name: string }) => w.name)).toEqual(["Agent book"]);
  const q = await call("run_query", { workbook: wb, sql: "SELECT sum(n) AS s FROM t" });
  expect(q.body.result.structuredContent.rows).toEqual([[3]]);

  // M.06: the agent proposes a saved query; nothing is saved until the owner approves.
  const proposed = await call("propose_saved_query", { workbook: wb, name: "Total n", sql: "SELECT sum(n) AS s FROM t" });
  expect(proposed.body.result.structuredContent.status).toBe("pending");
  expect(await ws.call("saved_queries", {})).toEqual([]);
  await dialog.getByRole("button", { name: "Proposals of Laptop agent" }).click();
  const proposals = page.getByRole("dialog", { name: "Proposals of “Laptop agent”" });
  await expect(proposals.getByRole("region", { name: "Proposal Total n" })).toContainText("SELECT sum(n) AS s FROM t");
  await proposals.getByRole("button", { name: "Approve Total n" }).click();
  await expect(proposals.getByRole("region", { name: "Proposal Total n" })).toContainText("approved");
  expect((await ws.call("saved_queries", {})).map((q: { name: string }) => q.name)).toEqual(["Total n"]);
  await proposals.getByRole("button", { name: "Close" }).click();

  // The activity shows the query; revoking ends access.
  await dialog.getByRole("button", { name: "Activity of Laptop agent" }).click();
  const activity = page.getByRole("dialog", { name: "Activity of “Laptop agent”" });
  await expect(activity.getByRole("table", { name: "Tool calls" })).toContainText("SELECT sum(n) AS s FROM t");
  await expect(activity).toContainText("1 rows");
  await activity.getByRole("button", { name: "Close" }).click();
  await dialog.getByRole("button", { name: "Revoke Laptop agent" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Revoke" }).click();
  await expect(dialog.getByRole("row")).toContainText("revoked");
  expect((await call("list_workbooks", {})).status).toBe(401);
  ws.close();
});

test("the title row names an agent once it has called, and its button opens the panel", async ({ page }) => {
  const wb = await server.createWorkbook("Pill book"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "t", sql: "SELECT i AS n FROM range(3) r(i)" });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  // What the agent does is told to pages that are connected, so the page connects first.
  await expect(page.locator(".toolbar[data-open]")).toBeVisible();
  const pill = page.locator(".agent-pill");
  await expect(pill).toHaveText("Connect agent");
  const made = await fetch(`${server.url}/api/agents`, { method: "POST", headers: { "Content-Type": "application/json", "X-Alephgrid-CSRF": "1" },
    body: JSON.stringify({ name: "Title agent", days: 7, scopes: ["read"], workbooks: [wb] }) }).then((r) => r.json()) as { secret: string };
  await fetch(`${server.url}/mcp`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${made.secret}` },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "describe_workbook", arguments: { workbook: wb } } }) });
  await expect(pill).toHaveText("Title agent");
  await pill.click();
  const panel = page.getByRole("complementary", { name: "Agent" });
  await expect(panel).toContainText("read only");
  await expect(panel).toContainText("Looked over the workbook");
  await pill.click();
  await expect(panel).toHaveCount(0);
});
