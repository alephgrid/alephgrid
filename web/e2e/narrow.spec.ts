// A narrow window: the Chart panel goes under the grid and leaves the chart it edits in view.

import { expect, test } from "@playwright/test";
import { Server } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("at 784 px a tall chart is in view above its panel, or can be scrolled to its foot", async ({ page }) => {
  const wb = await server.createWorkbook("Narrow"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_set", { sheet: 0, inputs: [["month", "sales"], ["Jan", "10"], ["Feb", "14"]].flatMap((r, row) => r.map((value, column) => ({ row, column, value }))) });
  await ws.call("set_sheet_charts", { sheet: 0, charts: [{ chart: "c1", kind: "column", title: "", row: 0, column: 3, width: 480, height: 420, data: { row: 0, column: 0, rows: 3, columns: 2 } }] });
  ws.close();
  await page.setViewportSize({ width: 784, height: 900 });
  await page.goto(`${server.url}/w/${wb}`);
  const chart = page.locator(".sheet-chart"), panel = page.locator('[data-panel="chart"]');
  await chart.focus();
  await page.keyboard.press("Enter");
  await expect(panel).toBeVisible();
  const foot = async () => { const c = (await chart.boundingBox())!, p = (await panel.boundingBox())!; return p.y - (c.y + c.height); };
  await expect.poll(foot).toBeGreaterThanOrEqual(0);
  await page.setViewportSize({ width: 784, height: 560 });
  await chart.hover({ position: { x: 100, y: 60 } });
  await page.mouse.wheel(0, 400);
  await expect.poll(foot).toBeGreaterThanOrEqual(0);
});
