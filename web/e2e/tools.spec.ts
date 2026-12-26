import { expect, test } from "@playwright/test";
import { Server, menuCommand, moreTool, choose } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("F.12: a list rule becomes a dropdown and refuses other values; dedupe makes a new table; formulas can be inspected", async ({ page }) => {
  const wb = await server.createWorkbook("Tools"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "people", sql: "SELECT * FROM (VALUES (1, 'Ann', 'gold'), (2, 'Bo', 'silver'), (3, 'Bo', 'gold')) v(id, name, tier)" });
  await ws.call("add_formula_column", { table: "people", name: "badge", formula: "=UPPER([@tier])", language: "sheet" });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
  await menuCommand(page, "Data", "Data tools…");
  const d = page.getByRole("dialog", { name: /Data tools/ });
  await choose(d.getByRole("combobox", { name: "Column", exact: true }), "tier");
  await d.getByRole("textbox", { name: "Rule values" }).fill("gold\nsilver");
  await d.getByRole("button", { name: "Add rule", exact: true }).click();
  await expect(d.getByRole("list", { name: "Rules" })).toContainText("tier: one of gold, silver · 0 rows break it now");
  // Dedupe by name: the second Bo goes, into a new table.
  await choose(d.getByRole("combobox", { name: "Transform", exact: true }), "dedupe");
  await d.getByRole("textbox", { name: "Transform argument" }).fill("name");
  await d.getByRole("button", { name: "Preview", exact: true }).click();
  await expect(d.getByRole("status")).toContainText("2 rows · 1 duplicates left out");
  await choose(d.getByRole("combobox", { name: "Formula column", exact: true }), "badge");
  await d.getByRole("button", { name: "Inspect", exact: true }).click();
  await expect(d).toContainText("Reads columns");
  await expect(d).toContainText("tier");
  await d.getByRole("textbox", { name: "New table name" }).fill("people_unique");
  await d.getByRole("button", { name: "Create table", exact: true }).click();
  await expect(page.getByRole("tab", { name: /people_unique/ })).toBeVisible();
  // Back in people: the tier editor offers the list, and another value is refused.
  await page.getByRole("tab", { name: "people", exact: true }).click();
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
  await expect(page.locator(".footer")).toContainText("3 rows");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.press("ArrowDown"); await page.keyboard.press("ArrowRight"); await page.keyboard.press("ArrowRight");
  // Alt+Down lists the allowed values; another one typed is refused.
  // The rule is read after the sheet is shown; until then the keys open the column's filter.
  await expect(async () => {
    await page.keyboard.press("Alt+ArrowDown");
    try { await expect(page.getByRole("option")).toHaveText(["gold", "silver"], { timeout: 1000 }); } catch (e) { await page.keyboard.press("Escape"); throw e; }
  }).toPass();
  await page.keyboard.press("Escape");
  await page.keyboard.type("platinum");
  await page.keyboard.press("Enter");
  await expect(page.locator("body")).toContainText("is not allowed in column \"tier\"");
  ws.close();
});

test("F.13: an XLSX download first says what it leaves out", async ({ page }) => {
  const wb = await server.createWorkbook("Compat"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "orders", sql: "SELECT * FROM (VALUES (1, 100.0)) v(id, amount)" });
  await ws.call("sheet_create", { name: "Report" });
  await ws.call("sheet_set", { sheet: 1, inputs: [{ row: 0, column: 0, value: "=SUM(orders[amount])" }] });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /Report/ }).click();
  await moreTool(page, "Export");
  await page.getByRole("menuitem", { name: /xlsx/i }).first().click();
  const d = page.getByRole("dialog", { name: "Export Excel workbook (.xlsx)" });
  const notes = d.getByRole("list", { name: "Changed in Excel" });
  await expect(notes).toContainText("Report!A1: the table formula =SUM(orders[amount]) is exported as its value \"100\"");
  await expect(notes).toContainText("1 table becomes a sheet of its own");
  // Sheets only: the table stays out of the file.
  await choose(d.getByLabel("Include"), "Sheets only");
  await expect(d.getByRole("list", { name: "Left out" })).toContainText("1 table: orders");
  await expect(notes).not.toContainText("becomes a sheet");
  const download = page.waitForEvent("download");
  await d.getByRole("button", { name: "Export", exact: true }).click();
  expect((await download).suggestedFilename()).toBe("Compat.xlsx");
  ws.close();
});

test("Data tools opened while the table is still opening lists its columns", async ({ page }) => {
  const wb = await server.createWorkbook("Tools early"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "people", sql: "SELECT * FROM (VALUES (1, 'Ann', 'gold')) v(id, name, tier)" });
  // Hold the Table's records until the dialog has been asked for.
  let release!: () => void;
  const released = new Promise<void>((r) => (release = r));
  const openIds = new Set<number>();
  await page.routeWebSocket(/\/ws\//, (route) => {
    const srv = route.connectToServer();
    route.onMessage((m) => {
      try { const f = JSON.parse(String(m)); if (f.op === "sheet_table_fetch") openIds.add(f.id); } catch { /* */ }
      srv.send(m);
    });
    srv.onMessage(async (m) => {
      try { const f = JSON.parse(String(m)); if (openIds.has(f.id)) await released; } catch { /* */ }
      route.send(m);
    });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
  await expect.poll(() => openIds.size).toBeGreaterThan(0);
  await menuCommand(page, "Data", "Data tools…");
  release();
  const d = page.getByRole("dialog", { name: /Data tools/ });
  await d.getByRole("combobox", { name: "Column", exact: true }).click();
  await expect(page.getByRole("option")).toHaveText(["id", "name", "tier"]);
  ws.close();
});
