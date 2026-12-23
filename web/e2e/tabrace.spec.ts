// Switching tables while one is still opening: the table whose tab is selected is the one
// shown, whatever order the server's replies arrive in.

import { expect, test } from "@playwright/test";
import { Server } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("a table that finishes opening after another tab was chosen does not replace it", async ({ page }) => {
  const wb = await server.createWorkbook("Tabs"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "people", sql: "SELECT id + 10 AS id FROM range(3) t(id)" });
  await ws.call("create_table_from_query", { name: "pets", sql: "SELECT id + 90 AS id FROM range(2) t(id)" });
  // Hold the reply with the records of "pets", and count the replies with those of "people".
  let releasePets: (() => void) | undefined;
  let petsId = -1, peopleRead = 0;
  const peopleIds = new Set<number>();
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    client.onMessage((m) => {
      const msg = JSON.parse(String(m));
      if (msg.op === "sheet_table_fetch" && msg.sheet === 1 && petsId === -1) petsId = msg.id;
      if (msg.op === "sheet_table_fetch" && msg.sheet === 0) peopleIds.add(msg.id);
      srv.send(m);
    });
    srv.onMessage((m) => {
      const msg = JSON.parse(String(m));
      if (msg.id === petsId && !releasePets) { releasePets = () => client.send(m); return; }
      if (peopleIds.has(msg.id)) peopleRead++;
      client.send(m);
    });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: "people", exact: true }).click();
  const value = page.locator(".formula-input");
  await expect(value).toHaveValue("10");
  const before = peopleRead;
  // Open pets, and go back to people before the records of pets have come.
  await page.getByRole("tab", { name: "pets", exact: true }).click();
  await expect.poll(() => !!releasePets).toBe(true);
  await page.getByRole("tab", { name: "people", exact: true }).click();
  await expect.poll(() => peopleRead).toBeGreaterThan(before);
  releasePets!();
  // The late reply for pets changes nothing: people stays, with its own records.
  await page.waitForTimeout(500);
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
  await expect(page.getByRole("tab", { name: "people", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".cell-ref")).toHaveText("A2");
  for (const id of ["10", "11", "12"]) {
    await expect(value).toHaveValue(id);
    await page.locator(".grid-host").press("ArrowDown");
  }
  await expect(value).toHaveValue("");
});
