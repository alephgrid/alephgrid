// Faults that a first-time walk-through found: the bar of a formula that picks on another sheet, a
// missing last bracket, a tab's name, rows typed with Tab, types that round, and deleting a table
// that other things read.

import { expect, test, type Page } from "@playwright/test";
import { Server, choose, getFile, goToCell, menuCommand, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
const connected: { close(): void }[] = [];
test.afterEach(() => { for (const ws of connected.splice(0)) ws.close(); });

async function setUp(page: Page, name: string, fill: (ws: WsClient) => Promise<unknown>) {
  const wb = await server.createWorkbook(name), ws = await server.connect(wb);
  connected.push(ws);
  await fill(ws);
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText(/^[A-Z]+\d+$/);
  const cell = async (sheet: number, r: number, c: number, i = 0) => (await ws.call("sheet_fetch", { sheet, row_start: r, row_count: 1, column_count: c + 1 })).rows[0]?.[c]?.[i] ?? "";
  return { ws, cell };
}
const formulaBar = (page: Page) => page.getByRole("combobox", { name: "Cell value or formula", exact: true });
const ORDERS = "SELECT i AS id, CASE WHEN i % 2 = 0 THEN 'north' ELSE 'south' END AS region, (i * 10)::DOUBLE AS amount FROM range(1, 31) r(i)";

test("the bar of an edit on another sheet keeps the edit, covers no layout and goes with it", async ({ page }) => {
  const { cell } = await setUp(page, "Bar", async (ws) => {
    await ws.call("sheet_create", { name: "Calc" });
    await ws.call("sheet_create", { name: "Data" });
    await ws.call("sheet_set", { sheet: 1, inputs: [{ row: 0, column: 0, value: "4" }, { row: 1, column: 0, value: "5" }] });
  });
  const input = formulaBar(page), bar = page.locator(".formula-elsewhere"), grid = page.locator(".grid-scroller");
  const top = (await grid.boundingBox())!.y;
  await goToCell(page, "C1");
  await input.fill("=SUM(A1,");
  await page.getByRole("tab", { name: /Data/ }).click();
  await expect(bar).toContainText("Editing Calc!C1");
  expect((await grid.boundingBox())!.y).toBe(top);
  await bar.click({ position: { x: 12, y: 8 } });
  await expect(input).toBeFocused();
  await expect(input).toHaveValue("=SUM(A1,");
  // The first Escape closes the help about SUM, the second ends the edit.
  await input.press("Escape"); await input.press("Escape");
  await expect(bar).toBeHidden();
  await expect(page.getByRole("tab", { name: /Calc/ })).toHaveAttribute("aria-selected", "true");
  expect(await cell(0, 0, 2)).toBe("");
});

test("a formula without its last brackets is saved with them, and a refused one keeps the cursor", async ({ page }) => {
  const { cell } = await setUp(page, "Brackets", async (ws) => {
    await ws.call("sheet_create", { name: "S" });
    await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "4" }, { row: 1, column: 0, value: "5" }] });
  });
  const input = formulaBar(page);
  await goToCell(page, "C1");
  await input.fill("=SUM(A1:A2"); await input.press("Enter");
  await expect.poll(() => cell(0, 0, 2, 2)).toBe("=SUM(A1:A2)");
  // Typed in the cell, with a bracket inside a text that is not one.
  await goToCell(page, "C2");
  await page.keyboard.type('=IF(SUM(A1:A2)>1,LEN("(a"');
  await page.keyboard.press("Enter");
  await expect.poll(() => cell(0, 1, 2, 2)).toBe('=IF(SUM(A1:A2)>1,LEN("(a"))');
  // This one is wrong in another way.
  await goToCell(page, "C3");
  await input.fill("=SUM(A1:A2)+*2"); await input.press("Enter");
  await expect(input).toBeFocused();
  await expect(input).toHaveValue("=SUM(A1:A2)+*2");
  expect(await input.evaluate((x: HTMLInputElement) => x.selectionStart)).toBeGreaterThan(1);
  expect(await cell(0, 2, 2)).toBe("");
});

test("a double click on a tab renames the sheet", async ({ page }) => {
  const { ws, cell } = await setUp(page, "Tabs", async (ws) => { await ws.call("sheet_create", { name: "One" }); await ws.call("sheet_create", { name: "Two" }); });
  const names = async () => (await ws.call("sheets")).map((s: { name: string }) => s.name);
  // The first press also opens the sheet.
  await page.getByRole("tab", { name: /Two/ }).dblclick();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("textbox")).toBeFocused();
  await expect(dialog.getByRole("textbox")).toHaveValue("Two");
  await page.keyboard.type("Costs");
  await page.keyboard.press("Enter");
  await expect.poll(names).toEqual(["One", "Costs"]);
  expect(await cell(1, 0, 0)).toBe("");
});

test("Enter after Tab goes to the column where the row began, and back with Shift", async ({ page }) => {
  const { cell } = await setUp(page, "Rows", (ws) => ws.call("sheet_create", { name: "S" }));
  const at = page.locator(".cell-ref");
  await goToCell(page, "B2");
  for (const row of [["a", "b", "c"], ["d", "e", "f"]]) {
    await page.keyboard.type(row[0]); await page.keyboard.press("Tab");
    await page.keyboard.type(row[1]); await page.keyboard.press("Tab");
    await page.keyboard.type(row[2]); await page.keyboard.press("Enter");
  }
  await expect(at).toHaveText("B4");
  await expect.poll(async () => [await cell(0, 2, 1), await cell(0, 2, 2), await cell(0, 2, 3)]).toEqual(["d", "e", "f"]);
  // An empty last cell: Tab, then Enter without typing.
  await page.keyboard.type("g"); await page.keyboard.press("Tab"); await page.keyboard.press("Enter");
  await expect(at).toHaveText("B5");
  // In reverse.
  await goToCell(page, "E9");
  await page.keyboard.type("1"); await page.keyboard.press("Shift+Tab");
  await expect(at).toHaveText("D9");
  await page.keyboard.type("2"); await page.keyboard.press("Shift+Enter");
  await expect(at).toHaveText("E8");
  // A cell chosen anew begins a new run.
  await page.keyboard.type("3"); await page.keyboard.press("Tab");
  await goToCell(page, "A9");
  await page.keyboard.type("4"); await page.keyboard.press("Enter");
  await expect(at).toHaveText("A10");
});

test("a type that would round amounts says so before the import", async ({ page }) => {
  await setUp(page, "Rounded", (ws) => ws.call("sheet_create", { name: "S" }));
  const dialog = await getFile(page, { name: "orders.csv", mimeType: "text/csv", buffer: Buffer.from("id,amount\n1,20.00\n2,49.50\n3,7.25\n") });
  const told = dialog.locator(".import-changes");
  const type = dialog.getByRole("combobox", { name: /amount/ });
  await expect(type).toBeVisible();
  await expect(told).toBeHidden();
  await choose(type, "Whole number");
  await expect(told).toHaveText("amount: 2 values would change as “Whole number”: 49.5 becomes 50. Choose another type to keep them.");
  await choose(dialog.getByRole("combobox", { name: /amount/ }), "Decimal, 2 places");
  await expect(told).toBeHidden();
});

test("deleting a table says what reads it, and a pivot without its source has two ways on", async ({ page }) => {
  const { ws } = await setUp(page, "Delete", async (ws) => {
    await ws.call("create_table_from_query", { name: "orders", sql: ORDERS });
    await ws.call("create_table_from_query", { name: "invoices", sql: "SELECT i AS id, 'east' AS region, 5.0::DOUBLE AS total FROM range(1, 4) r(i)" });
    await ws.call("sheet_create", { name: "Report" });
    await ws.call("sheet_set", { sheet: 2, inputs: [{ row: 0, column: 6, value: "=SUM(orders[amount])" }] });
    await ws.call("pivot_create", { sheet: 2, row: 0, column: 0, spec: { source: { from: "table", table: "orders" }, rows: [{ column: "region" }], columns: [], values: [{ column: "amount", aggregate: "sum" }], filters: [], subtotals: true, total_row: true, total_column: true, slicers: true } });
  });
  await page.getByRole("tab", { name: /orders/ }).click();
  await menuCommand(page, "Data", "Delete table…");
  // A formula reads it: there is no button that would be refused.
  const held = page.getByRole("alertdialog", { name: "“orders” cannot be deleted yet" });
  await expect(held).toContainText("A formula reads the table orders: Report!G1. Change or delete it first.");
  await expect(held.getByRole("button", { name: /^Delete/ })).toHaveCount(0);
  await held.getByRole("button", { name: "Go to Report!G1" }).click();
  await expect(page.locator(".cell-ref")).toHaveText("G1");
  // The page asks before it clears a cell that it has not read yet (#458).
  await expect(page.locator(".formula-input")).toHaveValue("=SUM(orders[amount])");
  await page.keyboard.press("Delete");
  await expect.poll(async () => (await ws.call("table_uses", { table: "orders" })).formulas).toEqual([]);

  await page.getByRole("tab", { name: /orders/ }).click();
  await menuCommand(page, "Data", "Delete table…");
  const ask = page.getByRole("alertdialog", { name: "Delete “orders”?" });
  await expect(ask).toContainText("This removes the table and its 30 rows. The pivot table at Report!A1 will keep its last numbers and stop updating. You cannot undo this");
  await ask.getByRole("button", { name: "Delete table" }).click();
  await expect(page.getByRole("tab", { name: /orders/ })).toHaveCount(0);

  await page.getByRole("tab", { name: /Report/ }).click();
  await goToCell(page, "A2");
  const panel = page.locator('[data-panel="pivot"]');
  if (!(await panel.isVisible())) await menuCommand(page, "Insert", /^Pivot table…/);
  await expect(panel).toContainText("The table “orders” was deleted");
  await expect(panel).not.toContainText(/Catalog|DESCRIBE/);
  await expect(panel.getByRole("button", { name: "Delete pivot table…" })).toBeVisible();
  await panel.getByRole("button", { name: "Choose another source…" }).click();
  await page.getByRole("dialog", { name: "Choose another source" }).getByRole("button", { name: "Use this source" }).click();
  await expect(page.getByText("The new source has no column “amount”: it was taken out of the pivot table.")).toBeVisible();
  const sheet = (await ws.call("sheets")).find((s: { name: string }) => s.name === "Report").index;
  await expect.poll(async () => { const { spec, problem } = (await ws.call("sheet_pivots", { sheet }))[0]; return [spec.source.table, spec.rows.length, spec.values.length, problem ?? null]; }).toEqual(["invoices", 1, 0, null]);
  await expect(panel.locator(".pivot-field", { hasText: "total" })).toBeVisible();
});
