// Histograms, mixed charts and the right axis.

import { expect, test, type Page } from "@playwright/test";
import { pick, Server } from "./server";

const server = new Server();
// A workbook with a connection stays open, and this server has room for two: close each one.
let open: { close(): void } | null = null;
test.afterEach(() => { open?.close(); open = null; });
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

const rows = [["Month", "Revenue", "Margin"], ["Jan", "42000", "0.25"], ["Feb", "47000", "0.31"], ["Mar", "52000", "0.4"], ["Apr", "48000", "0.35"]];

async function setUp(page: Page, kind: string, options?: Record<string, unknown>) {
  const wb = await server.createWorkbook("Chart types"), ws = await server.connect(wb);
  open = ws;
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_paste_cells", { sheet: 0, row: 0, column: 0, mode: "all", cells: rows.map((r) => r.map((value) => ({ value }))) });
  const chart = { chart: "one", kind, title: "", data: { row: 0, column: 0, rows: 5, columns: 3 }, row: 0, column: 4, width: 480, height: 300, ...(options ? { options } : {}) };
  await ws.call("set_sheet_charts", { sheet: 0, charts: [chart] });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^S/ }).click();
  return { ws, chart: page.locator(".sheet-chart") };
}

test("a mixed chart puts lines of another size on the right axis", async ({ page }) => {
  const { chart } = await setUp(page, "combo");
  await expect(chart).toContainText("Margin (right axis)");
  await expect(chart.locator("path.chart-line")).toHaveCount(1);
});

test("each series of a mixed chart is bars or a line, on the left or the right", async ({ page }) => {
  const { ws, chart } = await setUp(page, "combo", { lines: [1], right: [] });
  await expect(chart).not.toContainText("right axis");
  await chart.click({ position: { x: 100, y: 100 } });
  await page.getByRole("toolbar", { name: "Chart tools" }).getByRole("button", { name: "Edit", exact: true }).click();
  const panel = page.locator(".right-panel");
  await pick(panel, "Axis of Margin", "Right");
  await expect(chart).toContainText("Margin (right axis)");
  await expect(panel.getByRole("heading", { name: "Right axis" })).toBeVisible();
  // One series keeps the left axis, and one stays as bars.
  await expect(panel.getByRole("combobox", { name: "Axis of Revenue" })).toBeDisabled();
  await expect(panel.getByRole("combobox", { name: "Draw as bars or a line: Revenue" })).toBeDisabled();
  await expect.poll(async () => (await ws.call("sheet_charts", { sheet: 0 }))[0].options.right).toEqual([1]);
});

test("a histogram counts one column in buckets of the chosen size", async ({ page }) => {
  const { chart } = await setUp(page, "histogram", { category: 1, bin_size: 5000 });
  await expect(chart).toContainText("Distribution of revenue");
  // 40,000 to 44,999: one; 45,000 to 49,999: two; 50,000 to 54,999: one.
  await expect(chart.getByRole("table")).toContainText("45,000 to 49,9992");
});
