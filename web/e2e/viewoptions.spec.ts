// Split panes, full screen, R1C1, calculating by hand, and links to other workbooks.

import { expect, test, type Page } from "@playwright/test";
import { Server, goToCell, menuCommand } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

async function setUp(page: Page) {
  const wb = await server.createWorkbook("View"), ws = await server.connect(wb);
  const sheet = (await ws.call("sheet_create", { name: "One" })).index;
  await ws.call("sheet_set", { sheet, inputs: [{ row: 0, column: 0, value: "2" }, { row: 0, column: 1, value: "=A1*10" }] });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".grid-host")).toBeVisible();
  await goToCell(page, "B1");
  const bar = page.getByRole("combobox", { name: "Cell value or formula" });
  await expect(bar).toHaveValue("=A1*10");
  return { ws, sheet, bar, shown: async (row: number, column: number) => (await ws.call("sheet_fetch", { sheet, row_start: row, row_count: 1, column_count: column + 1 })).rows[0][column]?.[0] };
}
/** A View item with a tick is a choice, not a plain item. */
const toggle = async (page: Page, item: RegExp, menu = "View") => {
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: menu, exact: true }).click();
  await page.locator(".menu").getByText(item).click();
};
const type = async (page: Page, cell: string, text: string) => { await goToCell(page, cell); await page.keyboard.type(text); await page.keyboard.press("Enter"); };

test("a sheet splits, a bar moves with the keys and goes away", async ({ page }) => {
  const { ws } = await setUp(page);
  await goToCell(page, "D8");
  await menuCommand(page, "View", /^Split into four panes/);
  const across = page.getByRole("separator", { name: "Split between left and right" }), down = page.getByRole("separator", { name: "Split between top and bottom" });
  await expect(across).toBeVisible();
  const before = (await across.boundingBox())!.x;
  await across.focus();
  await across.press("ArrowRight");
  expect((await across.boundingBox())!.x).toBe(before + 24);
  await across.press("Delete");
  await expect(across).toBeHidden();
  await expect(down).toBeVisible();
  // It is there again after a reload, and freezing takes its place.
  await page.reload();
  await expect(down).toBeVisible();
  await menuCommand(page, "View", /^Freeze rows/);
  await expect(down).toBeHidden();
  ws.close();
});

test("full screen hides the tools and Escape returns", async ({ page }) => {
  const { ws } = await setUp(page);
  await toggle(page, /^Full screen/);
  await expect(page.getByRole("toolbar", { name: "Workbook tools" })).toBeHidden();
  await page.getByRole("button", { name: "Full screen Leave" }).click();
  await expect(page.getByRole("toolbar", { name: "Workbook tools" })).toBeVisible();
  await toggle(page, /^Full screen/);
  await expect(page.getByRole("toolbar", { name: "Workbook tools" })).toBeHidden();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("toolbar", { name: "Workbook tools" })).toBeVisible();
  ws.close();
});

test("formulas are shown and typed in R1C1", async ({ page }) => {
  const { ws, bar, shown } = await setUp(page);
  await toggle(page, /^R1C1 references/, "Formulas");
  await expect(bar).toHaveValue("=RC[-1]*10");
  await type(page, "C1", "=RC[-2]+R1C2");
  await expect.poll(() => shown(0, 2)).toBe("22");
  await goToCell(page, "C1");
  await expect(bar).toHaveValue("=RC[-2]+R1C2");
  await toggle(page, /^R1C1 references/, "Formulas");
  await expect(bar).toHaveValue("=A1+$B$1");
  ws.close();
});

test("by hand, results wait and the status bar says so", async ({ page }) => {
  const { ws, shown } = await setUp(page);
  await menuCommand(page, "Formulas", /^Calculation options/);
  const dialog = page.getByRole("dialog", { name: "Calculation options" });
  await dialog.getByRole("radio", { name: /^Manual/ }).check();
  await dialog.getByRole("button", { name: "Save" }).click();
  await type(page, "A1", "3");
  const marker = page.getByRole("button", { name: "Results may be out of date Calculate now" });
  await expect(marker).toBeVisible();
  expect(await shown(0, 1)).toBe("20");
  await marker.click();
  await expect(marker).toBeHidden();
  expect(await shown(0, 1)).toBe("30");
  ws.close();
});

test("a formula adds a cell over sheets, and the links dialog says when there are none", async ({ page }) => {
  const { ws, sheet, shown } = await setUp(page);
  const two = (await ws.call("sheet_create", { name: "Two" })).index;
  await ws.call("sheet_set", { sheet: two, inputs: [{ row: 0, column: 0, value: "5" }] });
  await ws.call("sheet_set", { sheet, inputs: [{ row: 3, column: 0, value: "=SUM(One:Two!A1)" }] });
  expect(await shown(3, 0)).toBe("7");
  await menuCommand(page, "Formulas", /^Links to other workbooks/);
  await expect(page.getByRole("dialog", { name: "Links to other workbooks" })).toContainText("No cell has a value from another workbook");
  ws.close();
});
