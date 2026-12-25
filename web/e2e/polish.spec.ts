// Smaller things that must stay right: typed times, the total row on paper, and
// slices with colours of their own.

import { expect, test, type Page } from "@playwright/test";
import { goToCell, menuCommand, Server } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

async function open(page: Page, wb: string, tab: RegExp) {
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: tab }).click();
}
const look = { hidden: [], frozen: 0, rules: [], formats: {} };

test("a typed time is a number", async ({ page }) => {
  const wb = await server.createWorkbook("Times"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "S" });
  await open(page, wb, /^S/);
  await goToCell(page, "A1");
  await page.keyboard.type("14:30");
  await page.keyboard.press("Enter");
  await page.keyboard.type("=A1*24=14.5");
  await page.keyboard.press("Enter");
  const cell = async (r: number) => (await ws.call("sheet_fetch", { sheet: 0, row_start: r, row_count: 1, column_count: 1 })).rows[0]?.[0]?.[0];
  await expect.poll(() => cell(1)).toBe("TRUE");
  expect(await cell(0)).toBe("14:30");
  ws.close();
});

test("a Table's total row is printed after its last record", async ({ page }) => {
  const wb = await server.createWorkbook("Totals on paper"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "sales", sql: "SELECT i AS id, i * 10 AS amount FROM range(1, 5) t(i)" });
  await ws.call("save_presentation", { table: "sales", presentation: { ...look, totals: { amount: "sum" } } });
  await open(page, wb, /sales/);
  await menuCommand(page, "File", /^Print…/);
  await expect(page.locator(".print-text", { hasText: /^Total$/ })).toBeVisible();
  await expect(page.locator(".print-text", { hasText: /^100$/ })).toBeVisible();
  ws.close();
});

test("each slice of a pie can have its own colour", async ({ page }) => {
  const wb = await server.createWorkbook("Slices"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_paste_cells", { sheet: 0, row: 0, column: 0, mode: "all", cells: [["Shop", "Sales"], ["A", "3"], ["B", "2"], ["C", "1"]].map((r) => r.map((value) => ({ value }))) });
  await ws.call("set_sheet_charts", { sheet: 0, charts: [{ chart: "one", kind: "pie", title: "", data: { row: 0, column: 0, rows: 4, columns: 2 }, row: 0, column: 3, width: 480, height: 320, options: { colors: ["", "#33475B"] } }] });
  await open(page, wb, /^S/);
  await expect.poll(() => page.locator(".sheet-chart").innerHTML()).toContain("--mark:#33475B");
  ws.close();
});
