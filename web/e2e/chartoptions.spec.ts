// The newer chart types, trendlines and labels, a chart on its own sheet, pictures and templates.

import { readFile } from "node:fs/promises";
import { expect, test, type Page } from "@playwright/test";
import { menuCommand, pick, Server } from "./server";

const server = new Server();
let open: { close(): void } | null = null;
test.afterEach(() => { open?.close(); open = null; });
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

const months = [["Month", "Sales", "Costs"], ["Jan", "10", "4"], ["Feb", "20", "6"], ["Mar", "30", "9"], ["Apr", "40", "11"]];

async function setUp(page: Page, kind: string, rows = months, options?: Record<string, unknown>) {
  const wb = await server.createWorkbook("Chart options"), ws = await server.connect(wb);
  open = ws;
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_paste_cells", { sheet: 0, row: 0, column: 0, mode: "all", cells: rows.map((r) => r.map((value) => ({ value }))) });
  const chart = { chart: "one", kind, title: "", data: { row: 0, column: 0, rows: rows.length, columns: rows[0].length }, row: 0, column: 5, width: 480, height: 320, ...(options ? { options } : {}) };
  await ws.call("set_sheet_charts", { sheet: 0, charts: [chart] });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^S/ }).click();
  const box = page.locator(".sheet-chart");
  const edit = async () => {
    await box.click({ position: { x: 60, y: 12 } });
    await page.getByRole("toolbar", { name: "Chart tools" }).getByRole("button", { name: "Edit", exact: true }).click();
    return page.locator(".right-panel");
  };
  const menu = async (item: string) => {
    // The menu has these items once the server has said what it keeps with a chart.
    const wanted = page.getByRole("menuitem", { name: item });
    await expect(async () => {
      await page.keyboard.press("Escape");
      await box.click({ position: { x: 60, y: 12 } });
      await page.getByRole("button", { name: "More chart actions" }).click();
      await expect(wanted).toBeVisible({ timeout: 1000 });
    }).toPass();
    await wanted.click();
  };
  return { ws, box, edit, menu };
}

test("a trendline shows its equation and goes on past the data", async ({ page }) => {
  const { ws, box, edit } = await setUp(page, "column");
  const panel = await edit();
  await panel.getByRole("button", { name: "Add a trendline" }).click();
  await expect(box.locator("path.chart-trend")).toHaveCount(1);
  await panel.getByRole("checkbox", { name: "Show the equation" }).check();
  await panel.getByRole("checkbox", { name: "Show R²" }).check();
  // In the legend, where no line crosses it.
  await expect(box.locator(".chart-key", { hasText: "Linear" })).toContainText("y = 10x · R² = 1");
  await panel.getByRole("textbox", { name: "Periods forward of trendline 1" }).fill("2");
  await expect.poll(async () => (await ws.call("sheet_charts", { sheet: 0 }))[0].options.trends).toEqual([{ series: 0, kind: "linear", forward: 2, equation: true, r2: true }]);
});

test("error bars and labels with a number format", async ({ page }) => {
  const { box, edit } = await setUp(page, "line");
  const panel = await edit();
  await panel.getByRole("button", { name: "Add error bars" }).click();
  await expect(box.locator("path.chart-error").first()).toBeAttached();
  await panel.getByRole("checkbox", { name: "Data labels" }).check();
  await pick(panel, "Number format", "Another format…");
  await panel.getByRole("textbox", { name: "Format code" }).fill("$0.0");
  await expect(box).toContainText("$40.0");
});

test("a number format is used by labels that came by themselves", async ({ page }) => {
  const { box, edit } = await setUp(page, "column", months.map((r) => r.slice(0, 2)));
  await expect(box.locator(".chart-value")).toHaveText(["10", "20", "30", "40"]);
  const panel = await edit();
  // A usual format is chosen by an example; another one is a code.
  await pick(panel, "Number format", "$1,234.56");
  await expect(box.locator(".chart-value")).toHaveText(["$10.00", "$20.00", "$30.00", "$40.00"]);
  await pick(panel, "Number format", "Another format…");
  await panel.getByRole("textbox", { name: "Format code" }).fill("$0.0");
  await expect(box.locator(".chart-value")).toHaveText(["$10.0", "$20.0", "$30.0", "$40.0"]);
  // The axis has the same money sign.
  await expect(box.locator(".chart-tick", { hasText: "$40" })).toBeVisible();
});

test("a value stands past the end of its error bar", async ({ page }) => {
  const { box } = await setUp(page, "column", months.map((r) => r.slice(0, 2)), { errors: [{ series: 0, kind: "fixed", amount: 8 }] });
  const [bar, text] = [await box.locator("path.chart-error").first().boundingBox(), await box.locator(".chart-value").first().boundingBox()];
  expect(text!.y + text!.height).toBeLessThanOrEqual(bar!.y + 4);
});

test("bounds of a forecast are a band around its line", async ({ page }) => {
  const { box } = await setUp(page, "line", [["Month", "Sales", "Forecast", "Lower bound", "Upper bound"], ["2025-01-01", "10", "", "", ""], ["2025-02-01", "12", "12", "12", "12"], ["2025-03-01", "", "14", "11", "17"], ["2025-04-01", "", "16", "10", "22"]]);
  await expect(box.locator("path.chart-line")).toHaveCount(2);
  await expect(box.locator("path.chart-range")).toHaveCount(1);
  await expect(box.locator(".chart-key")).toHaveText(["Sales", "Forecast", "Lower to upper bound"]);
});

test("a chart that cannot show its cells says what is there and where to change it", async ({ page }) => {
  const { box } = await setUp(page, "stock", months.map((r) => r.slice(0, 2)));
  await expect(box).toContainText("Now: one column of numbers.");
  await box.getByRole("button", { name: "Change type" }).click();
  await expect(page.locator(".right-panel").getByRole("radio", { name: "Stock" })).toBeFocused();
  await box.getByRole("button", { name: "Choose data" }).click();
  await expect(page.locator(".right-panel").getByRole("textbox", { name: "Data range" })).toBeFocused();
});

test("a type without trendlines says so", async ({ page }) => {
  const { edit } = await setUp(page, "waterfall");
  await expect((await edit()).getByText("A waterfall chart has no trendlines.")).toBeVisible();
});

for (const kind of ["waterfall", "funnel", "pareto", "radar", "treemap", "sunburst", "gauge", "box", "bubble"]) {
  test(`a ${kind} chart is drawn with its values for screen readers`, async ({ page }) => {
    const { box } = await setUp(page, kind);
    await expect(box.locator(`svg.chart-${kind}`)).toBeVisible();
    await expect(box.getByRole("table", { name: "Chart values" })).toBeAttached();
  });
}

test("a stock chart says what it needs, and draws rises and falls", async ({ page }) => {
  const { box } = await setUp(page, "stock", [["Day", "Open", "High", "Low", "Close"], ["Mon", "10", "14", "9", "13"], ["Tue", "13", "15", "10", "11"]]);
  await expect(box.locator("rect.chart-candle")).toHaveCount(2);
  await expect(box.locator("rect.chart-candle.chart-hollow")).toHaveCount(1);
});

test("a chart moves to a sheet of its own, reads the same cells, and comes back with Undo", async ({ page }) => {
  const { ws, box, menu } = await setUp(page, "column");
  await menu("Move to a new sheet");
  await page.getByRole("dialog").getByRole("button", { name: "Move" }).click();
  await expect(page.getByRole("tab", { name: /^Chart/ })).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".sheet-charts.filled .sheet-chart.fill")).toBeVisible();
  await expect(box).toContainText("Sales");
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 1, column: 1, value: "77" }] });
  await expect(box.getByRole("table", { name: "Chart values" })).toContainText("77");
  // One step brought it here, sheet and all; Undo (after the value above) takes both back.
  await ws.call("step_undo", {});
  await menuCommand(page, "Edit", /^Undo/);
  await expect(page.getByRole("tab", { name: /^Chart/ })).toHaveCount(0);
  await expect.poll(async () => (await ws.call("sheet_charts", { sheet: 0 })).length).toBe(1);
});

test("a chart downloads as SVG and PNG", async ({ page }) => {
  const { menu } = await setUp(page, "column");
  const [svg] = await Promise.all([page.waitForEvent("download"), menu("Download as SVG")]);
  const text = await readFile(await svg.path(), "utf8");
  expect(text).toContain("xmlns=\"http://www.w3.org/2000/svg\"");
  expect(text).not.toContain("var(--");
  const [png] = await Promise.all([page.waitForEvent("download"), menu("Download as PNG")]);
  expect((await readFile(await png.path())).subarray(1, 4).toString()).toBe("PNG");
});

test("a template keeps the look and is applied to another chart", async ({ page }) => {
  const { ws, box, menu, edit } = await setUp(page, "line", months, { smooth: true, legend: "bottom", subtitle: "Mine" });
  await menu("Save as template…");
  await page.getByRole("dialog").getByLabel("Name").fill("House");
  await page.getByRole("dialog").getByRole("button", { name: "Save template" }).click();
  await expect.poll(() => ws.call("chart_templates")).toEqual([{ name: "House", kind: "line", options: { legend: "bottom", smooth: true } }]);
  const panel = await edit();
  await panel.getByRole("radio", { name: "Column", exact: true }).click();
  await pick(panel, "Legend", "None");
  await menu("Apply template…");
  await expect(page.getByRole("dialog", { name: "Apply chart template" })).toBeVisible();
  await page.getByRole("button", { name: "Apply House" }).click();
  await expect(box.locator("svg.chart-line")).toBeVisible();
  await expect.poll(async () => (await ws.call("sheet_charts", { sheet: 0 }))[0].options).toMatchObject({ legend: "bottom", smooth: true, subtitle: "Mine" });
});
