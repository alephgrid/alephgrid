import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";
import { Server, menuCommand, choose } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("formula help searches a bounded catalog and says where each formula works", async ({ page }) => {
  const wb = await server.createWorkbook("Catalog");
  await page.goto(`${server.url}/w/${wb}`);
  await menuCommand(page, "Help", "Function help");
  const dialog = page.getByRole("dialog", { name: "Function help" });
  const search = dialog.getByRole("searchbox", { name: "Search functions" });
  await expect(search).toBeFocused();
  await expect(dialog.getByRole("status")).toHaveText("612 functions");
  await expect(dialog.getByRole("region", { name: "Matching functions" }).getByRole("button")).toHaveCount(612);
  await search.fill("XLOOKUP");
  const details = dialog.getByRole("region", { name: "Function details" });
  await expect(details).toContainText("Works in cells and in table columns.");
  await expect(details).toContainText("=XLOOKUP(2,A1:A4,B1:B4)");
  await expect(details.getByRole("term").filter({ hasText: "match_mode" })).toBeVisible();
  // The cells an example reads are beside it.
  await expect(details.getByRole("table", { name: "Cells of the example" })).toBeVisible();
  // What is there for the makers of the list is not on the page.
  await expect(details).not.toContainText(/xlookup-\d|tested case|certified|local patch/i);
  const axe = await new AxeBuilder({ page }).include('.catalog-dialog').analyze();
  expect(axe.violations.filter(v => v.impact === "serious" || v.impact === "critical")).toEqual([]);
  await search.fill("SUMIFS");
  await dialog.getByRole("region", { name: "Matching functions" }).getByRole("button", { name: "SUMIFS", exact: true }).click();
  await expect(details).not.toContainText("Known differences");
  // A known gap stays labelled as such, with its reason.
  await search.fill("YEAR");
  await dialog.getByRole("region", { name: "Matching functions" }).getByRole("button", { name: "YEAR", exact: true }).click();
  await expect(details).toContainText("Known differences from other spreadsheets");
  await expect(details).toContainText("Empty cell is serial 0");
  await search.fill("IMPORTDATA");
  await choose(dialog.getByLabel("Where it works"), "Not available yet");
  await expect(details).toContainText("Not available in cells yet.");
  await search.fill("does-not-exist");
  await expect(dialog.getByRole("status")).toHaveText("0 functions");
  await expect(details).toHaveText("No function matches.");
  await search.press("Escape");
  await expect(dialog).toHaveCount(0);
});

test("built-in completion inserts a real sheet formula without suggesting inside text", async ({ page }) => {
  const wb = await server.createWorkbook("Built-ins");
  const ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Examples" });
  await ws.call("sheet_set", { sheet: 0, inputs: [
    { row: 0, column: 0, value: "1" }, { row: 1, column: 0, value: "2" }, { row: 2, column: 0, value: "2" },
    { row: 0, column: 1, value: "10" }, { row: 1, column: 1, value: "20" }, { row: 2, column: 1, value: "30" },
  ] });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("grid", { name: /^Sheet/ })).toBeVisible();
  await expect(page.locator(".cell-ref")).not.toHaveText("");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  const editor = page.getByRole("combobox", { name: "Cell value or formula", exact: true });
  const suggestions = page.getByRole("region", { name: "Function suggestions" });
  for (const text of ['SUM', '="SUM', '="a""SUM', "='SUM"]) {
    await editor.fill(text);
    await expect(suggestions).toBeHidden();
  }
  await editor.fill("=XLO");
  await expect(suggestions).toContainText("XLOOKUP(lookup_value");
  await editor.press("Tab");
  await expect(editor).toHaveValue("=XLOOKUP(");
  await expect(suggestions).toContainText("return_array");
  // The arrows choose another one of the list.
  await editor.fill("=SU");
  await editor.press("ArrowDown"); await editor.press("Enter");
  await expect(editor).toHaveValue("=SUMIF(");
  await editor.fill("=XLOOKUP(2,A1:A3,B1:B3)");
  await editor.press("Enter");
  const cell = async () => (await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 1, column_count: 3 })).rows[0]?.[2]?.[0];
  await expect.poll(cell).toBe("20");
  await page.reload();
  await expect.poll(cell).toBe("20");
  ws.close();
});

test("a formula offers the tables of the workbook and their columns", async ({ page }) => {
  const wb = await server.createWorkbook("Table names"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "sales", sql: "SELECT 5 AS units, 7 AS revenue" });
  await ws.call("sheet_create", { name: "Calc" });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /Calc/ }).click();
  const editor = page.getByRole("combobox", { name: "Cell value or formula", exact: true });
  const suggestions = page.getByRole("region", { name: "Function suggestions" });
  await editor.fill("=SUM(sal");
  await expect(suggestions).toContainText("sales");
  await editor.fill("=SUM(sales[");
  await expect(suggestions).toContainText("units");
  await editor.fill("=SUM(sales[rev");
  await expect(suggestions).not.toContainText("units");
  await editor.press("Tab");
  await expect(editor).toHaveValue("=SUM(sales[revenue]");
  await editor.pressSequentially(")"); await editor.press("Enter");
  const calc = (await ws.call("sheets")).find((s: { name: string }) => s.name === "Calc").index;
  await expect.poll(async () => (await ws.call("sheet_fetch", { sheet: calc, row_start: 0, row_count: 1, column_count: 1 })).rows[0]?.[0]?.[0]).toBe("7");
  ws.close();
});

test("sheet built-ins are not offered as DuckDB column formulas", async ({ page }) => {
  const wb = await server.createWorkbook("Table catalog boundary");
  await server.api(`/api/workbooks/${wb}/import?filename=data.csv`, { method: "POST", body: "id,value\n1,10\n" });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".footer")).toContainText("1 row");
  const editor = page.getByRole("combobox", { name: "Cell value or formula", exact: true });
  await editor.fill("=XLO");
  await expect(page.getByRole("region", { name: "Function suggestions" })).toBeHidden();
});
