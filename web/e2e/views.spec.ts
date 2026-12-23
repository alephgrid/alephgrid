// 2.07: saved views (live) with filters and hidden columns survive a reload; snapshots
// copy rows into a new table.

import { expect, test } from "@playwright/test";
import { Server, menuCommand, filterBy } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("save a view, reload, re-apply it, and snapshot it", async ({ page }) => {
  const wb = (await server.api<{ id: string }>("/api/workbooks", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: "Views" }),
  })).id;
  await server.api(`/api/workbooks/${wb}/import?filename=people.csv`, { method: "POST", body: "id,name,amount\n1,Ada,10\n2,Linus,-3\n3,Grace,7\n" });
  // Hold the display formats, so readiness is tested independently of speed.
  let releasePresentation: (() => void) | undefined;
  let presentationId = -1;
  await page.routeWebSocket(/\/ws\//, ws => {
    const srv = ws.connectToServer();
    ws.onMessage(m => {
      const msg = JSON.parse(String(m));
      if (msg.op === "presentation" && presentationId === -1) presentationId = msg.id;
      srv.send(m);
    });
    srv.onMessage(m => {
      const msg = JSON.parse(String(m));
      if (msg.id === presentationId && !releasePresentation) releasePresentation = () => ws.send(m);
      else ws.send(m);
    });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
  await expect.poll(() => !!releasePresentation).toBe(true);

  // Filter amount >= 0 while the display formats are still on their way: opening does not wait
  // for them, and their late arrival does not undo the filter. Then hide the id column.
  await filterBy(page, "amount", "is greater than or equal to", "0");
  await expect(page.locator(".footer")).toContainText("2 of 3 rows");
  releasePresentation!();
  await page.locator(".grid-scroller").click({ button: "right", position: { x: 70, y: 12 } });
  await page.getByRole("menuitem", { name: "Hide column", exact: true }).click();

  // Save it.
  await menuCommand(page, "Data", "Saved views…");
  await page.getByRole("menuitem", { name: "Save view as…" }).click();
  await page.getByRole("dialog", { name: "Save view" }).getByLabel("View name").fill("Positive");
  await page.getByRole("dialog", { name: "Save view" }).getByRole("button", { name: "Save view" }).click();
  await expect(page.locator(".toast-success").last()).toContainText("Saved view “Positive”");

  // The filter and the hidden column are the workbook's own: a reload keeps both.
  await page.reload();
  await expect(page.locator(".footer")).toContainText("2 of 3 rows");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.press("ArrowDown");
  await expect(page.locator(".cell-ref")).toHaveText("B2");
  await expect(page.locator(".formula-input")).toHaveValue("Ada");

  // Cleared, the saved view brings the filter back.
  await page.getByRole("button", { name: "Clear filter" }).click();
  await expect(page.locator(".footer")).toContainText(/(^|\D)3 rows/);
  await menuCommand(page, "Data", "Saved views…");
  await page.getByRole("menuitem", { name: "Positive" }).click();
  await expect(page.locator(".footer")).toContainText("2 of 3 rows");
  await menuCommand(page, "Data", "Saved views…");
  await expect(page.getByRole("menuitem", { name: "✓ Positive" })).toBeVisible();

  // Snapshot.
  await page.getByRole("menuitem", { name: "Save rows as a new Table (snapshot)…" }).click();
  const snap = page.getByRole("dialog", { name: "Save rows as a new Table" });
  await expect(snap).toContainText("Copies the 2 rows shown");
  await snap.getByRole("button", { name: "Create Table" }).click();
  await expect(page.getByRole("tab", { name: /people_snapshot/ })).toBeVisible();
  // Every column of the rows shown is copied: hiding a column is how the sheet looks.
  expect(await server.exportCsv(wb, { table: "people_snapshot", sort: [], filters: [], hidden: [] })).toBe("id,name,amount\n1,Ada,10\n3,Grace,7\n");
});
