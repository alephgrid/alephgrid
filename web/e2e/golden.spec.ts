// The golden path (backlog E4.4.4; the gate every release passes): an agent proposes a change
// over MCP, another person reviews it as a redline, signs it off, the change applies with a
// receipt, the data really changed, and the change can be reverted. Separation of duties: the
// agent acts for Ada, so Bea decides.

import { expect, test, type APIRequestContext } from "@playwright/test";
import { Server } from "./server";

const server = new Server(["--auth", "accounts"]);
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("an agent proposes, a person signs off, the change applies with a receipt and reverts", async ({ browser }) => {
  const url = server.url;
  const headers = { Origin: url, "X-Alephgrid-CSRF": "1" };
  const call = async (ctx: APIRequestContext, method: "get" | "post", path: string, data?: unknown) => {
    const r = await ctx[method](`${url}${path}`, { data, headers });
    expect(r.ok(), `${path}: ${r.status()} ${await r.text()}`).toBe(true);
    return r.headers()["content-type"]?.includes("json") ? r.json() : null;
  };

  // Ada sets the server up, makes a workbook with a table and an agent connection.
  const adaCtx = await browser.newContext();
  const code = /setup code (\S+)/.exec(server.output)?.[1];
  expect(code, server.output).toBeTruthy();
  await call(adaCtx.request, "post", "/api/auth/setup", { code, email: "ada@example.com", name: "Ada", password: "correct horse battery" });
  const [space] = await call(adaCtx.request, "get", "/api/spaces");
  const wb = (await call(adaCtx.request, "post", "/api/workbooks", { name: "Receivables", space: space.id })).id;
  const csv = "id,customer,status\n1,Acme,open\n2,Globex,open\n3,Initech,open\n";
  const imported = await adaCtx.request.post(`${url}/api/workbooks/${wb}/import?filename=invoices.csv`, { data: csv, headers });
  expect(imported.ok(), await imported.text()).toBe(true);
  const agent = await call(adaCtx.request, "post", "/api/agents", { name: "Collections bot", space: space.id, days: 7, scopes: ["read", "propose"] });
  const token: string = agent.secret;

  // Bea joins as an owner of the space: she decides on what agents propose.
  const invite = await call(adaCtx.request, "post", `/api/orgs/${space.org_id}/invites`, { email: "bea@example.com", space: space.id, space_role: "owner" });
  const beaCtx = await browser.newContext();
  await call(beaCtx.request, "post", "/api/invites/accept", { code: invite.code, name: "Bea", password: "another long password" });

  // The agent reads, then proposes; nothing changes yet.
  const mcp = async (name: string, args: unknown) => {
    const r = await fetch(`${url}/mcp`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }) });
    expect(r.status).toBe(200);
    return (await r.json()).result;
  };
  const tables = await mcp("describe_workbook", { workbook: wb });
  expect(JSON.stringify(tables.structuredContent)).toContain("invoices");
  const proposed = await mcp("propose_sql_change", { workbook: wb, sql: "UPDATE invoices SET status = 'paid' WHERE id <= 2", title: "Mark Acme and Globex paid", rationale: "Both payments cleared in the bank feed on Friday." });
  expect(proposed.isError, JSON.stringify(proposed)).toBe(false);
  const paid = async () => (await mcp("run_query", { workbook: wb, sql: "SELECT count(*) AS n FROM invoices WHERE status = 'paid'" })).structuredContent.rows[0][0];
  expect(await paid()).toBe(0);

  // Bea finds it in her review inbox and opens the redline.
  const page = await beaCtx.newPage();
  await page.goto(url);
  await page.getByRole("link", { name: /^Review/ }).click();
  await expect(page).toHaveURL(/\/review$/);
  const row = page.getByRole("listitem").filter({ hasText: "Mark Acme and Globex paid" });
  await expect(row).toContainText("Changes 2 rows of invoices");
  await row.click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Mark Acme and Globex paid");
  await expect(page.getByRole("complementary", { name: "About this change" })).toContainText("Both payments cleared");
  const diff = page.getByRole("table", { name: "Changes to invoices" });
  await expect(diff.locator("tr.rl-mod")).toHaveCount(2);
  await expect(diff.locator("ins.rl-new").first()).toHaveText("paid");
  await expect(diff.locator("del.rl-old").first()).toHaveText("open");

  // She signs it off: the sheet says exactly what will be applied.
  await page.getByRole("button", { name: "Approve…" }).click();
  const sheet = page.getByRole("dialog", { name: "Sign off this change" });
  await expect(sheet).toContainText("Apply 2 row changes to invoices, from revision 1, proposed by Collections bot.");
  await sheet.getByRole("button", { name: "Sign and apply" }).click();
  await expect(page.locator(".state-chip")).toHaveText("applied");
  const receipt = page.getByRole("region", { name: "Receipt" });
  await expect(receipt).toContainText("#");
  await expect(receipt).toContainText("signed by Bea");
  expect(await paid()).toBe(2);

  // An applied change can be reverted, as a new change.
  // Exact: the change belongs to an agent run, so "Revert this run…" is offered beside it.
  await page.getByRole("button", { name: "Revert", exact: true }).click();
  await expect(page.locator(".state-chip")).toHaveText("reverted");
  expect(await paid()).toBe(0);

  // The agent cannot approve its own proposal, and Ada cannot approve her agent's.
  const second = await mcp("propose_sql_change", { workbook: wb, sql: "DELETE FROM invoices WHERE id = 3", title: "Drop Initech" });
  const csId = second.structuredContent.changeset;
  const self = await adaCtx.request.post(`${url}/api/workbooks/${wb}/changesets/${csId}/decide`, { data: { approve: true }, headers });
  expect(self.status()).toBe(403);
});
