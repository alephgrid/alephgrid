import { expect, test, type Page } from "@playwright/test";
import { Server, menuCommand, moreTool, getFile, choose } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

async function shown(page: Page, r: number, c: number): Promise<string> {
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < r; i++) await page.keyboard.press("ArrowDown");
  for (let i = 0; i < c; i++) await page.keyboard.press("ArrowRight");
  // The accessible cell follows the keys on the next frame: read it once it has this address.
  const id = await page.locator(".grid-host").getAttribute("aria-activedescendant");
  const cell = page.locator(`[aria-rowindex="${r + 2}"] > #${id}[aria-colindex="${c + 1}"]`);
  return (await cell.textContent({ timeout: 500 }).catch(() => null)) ?? "(another cell is active)";
}

async function addColumn(page: Page, name: string, formula: string) {
  await page.getByRole("button", { name: "Add column" }).click();
  const d = page.getByRole("dialog", { name: "Add column" });
  await d.getByLabel("Name").fill(name);
  await d.getByRole("textbox", { name: /^Formula/ }).fill(formula);
  await d.getByRole("button", { name: "Add column" }).click();
  await expect(d).toBeHidden();
}

/** F.15 analyst gate, without SQL: import, enrich by XLOOKUP, conditional totals, a report
 *  with totals and a chart, a filtered dashboard, refreshed data, reopening, and an export
 *  that states what it cannot keep. Values by hand from the two files. */
test("F.15: the analyst workflow runs end to end without SQL", async ({ page }) => {
  test.setTimeout(120_000);
  await page.goto(server.url);
  const upload = async (name: string, csv: string) => {
    const file = { name, mimeType: "text/csv", buffer: Buffer.from(csv) };
    // The first file opens from the home page in a workbook of its own.
    if (/\/w\//.test(page.url())) await getFile(page, file); else await page.locator('input[type="file"]').setInputFiles(file);
    await page.getByRole("dialog", { name: "Get data" }).getByRole("button", { name: "Add to workbook", exact: true }).click();
    await expect(page.getByRole("tab", { name: new RegExp(name.replace(".csv", "")) })).toBeVisible();
  };
  await upload("orders.csv", "id,customer,amount\n1,10,100\n2,11,50\n3,10,25\n4,12,10\n");
  await upload("customers.csv", "id,name,region\n10,Ann,West\n11,Bo,East\n12,Cy,West\n");
  // Enrich orders with each customer's region; total each customer's orders.
  await page.getByRole("tab", { name: /orders/ }).click();
  await addColumn(page, "region", '=XLOOKUP([@customer],customers[id],customers[region],"none")');
  await expect.poll(() => shown(page, 1, 3)).toContain("West");
  await page.getByRole("tab", { name: /customers/ }).click();
  await addColumn(page, "total", "=SUMIFS(orders[amount],orders[customer],[@id])");
  await expect.poll(() => shown(page, 1, 3)).toContain("125");
  // A report by region with totals and a line chart: East 50, West 135, total 185.
  await menuCommand(page, "Data", /^Analyze…/);
  const d = page.getByRole("complementary", { name: "Analyze" });
  await choose(d.getByRole("combobox", { name: "Source table", exact: true }), "orders");
  const rowChips = d.getByRole("region", { name: "Rows" }).getByRole("button", { name: /^Remove / });
  while (await rowChips.count()) await rowChips.first().click();
  await choose(d.getByRole("combobox", { name: "Add field to Rows" }), "region");
  await choose(d.getByRole("combobox", { name: "Aggregate of value 1" }), "Sum");
  await choose(d.getByRole("combobox", { name: "Column of value 1" }), "amount");
  // L.05c (d): the calculated-values hint follows the value's name.
  await expect(d.getByText("Refer to values as [@sum_amount]")).toBeVisible();
  await d.getByRole("textbox", { name: "Name of value 1" }).fill("revenue");
  await expect(d.getByText("Refer to values as [@revenue]")).toBeVisible();
  await choose(d.getByRole("combobox", { name: "Chart kind", exact: true }), "Line");
  await d.getByRole("button", { name: "Run", exact: true }).click();
  const res = page.getByRole("region", { name: "Analysis result" });
  await expect(res.getByRole("table", { name: "Chart values" })).toContainText("135");
  // L.05c (c): the chart is no taller than the results area, so scrolled into view its base
  // and category labels show together.
  const area = (await res.boundingBox())!, drawn = (await res.locator("svg.chart").boundingBox())!;
  expect(drawn.height).toBeLessThanOrEqual(area.height);
  await expect(res.locator("table.result-table").last()).toContainText("185");
  await d.getByRole("textbox", { name: "Analysis name" }).fill("Revenue by region");
  await d.getByRole("button", { name: "Save", exact: true }).click();
  await expect(d.getByRole("status")).toContainText("Saved");
  await d.getByRole("button", { name: "Close Analyze" }).click();
  // Filtered: a dashboard sliced to East.
  await menuCommand(page, "Tools", "Dashboards");
  const b = page.getByRole("dialog", { name: "Dashboards" });
  await b.getByRole("group", { name: "Analyses on the dashboard" }).getByRole("checkbox", { name: "Revenue by region" }).check();
  await choose(b.getByRole("combobox", { name: "Slicer table" }), "orders");
  await choose(b.getByRole("combobox", { name: "Slicer column" }), "region");
  await b.getByRole("group", { name: "Slicer values" }).getByRole("checkbox", { name: /East/ }).check();
  await b.getByRole("button", { name: "Save", exact: true }).click();
  await expect(b.getByRole("region", { name: "Revenue by region" })).not.toContainText("West");
  await b.getByRole("button", { name: "Close", exact: true }).click();
  // Changed data, from another session: Cy moves East; the open orders view follows.
  const wb = new URL(page.url()).pathname.split("/")[2];
  const ws = await server.connect(wb);
  const view = await ws.call("open_view", { spec: { table: "customers", sort: [], filters: [] } });
  await ws.call("edit", { view_id: view.view_id, edits: [{ row: 2, column: "region", value: "East" }] });
  await page.getByRole("tab", { name: /orders/ }).click();
  await expect.poll(() => shown(page, 4, 3)).toContain("East");
  // A sheet that reads the tables, kept across reopening.
  await page.getByRole("button", { name: "New sheet", exact: true }).click();
  await page.getByRole("menuitem", { name: /^New sheet/ }).click();
  await expect(page.getByRole("grid", { name: /^Sheet Sheet\d+$/ })).toBeVisible();
  const bar = page.getByRole("combobox", { name: "Cell value or formula", exact: true });
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  await bar.fill('=SUMIFS(orders[amount],orders[region],"West")');
  await bar.press("Enter");
  await expect.poll(() => shown(page, 0, 0)).toContain("125");
  await page.reload();
  await page.getByRole("tab", { name: /Sheet/ }).click();
  await expect.poll(() => shown(page, 0, 0)).toContain("125");
  // Export: the download first says what is left out of the file; tables come along as sheets.
  await moreTool(page, "Export");
  await page.getByRole("menuitem", { name: /xlsx/i }).first().click();
  const dialog = page.getByRole("dialog", { name: "Export Excel workbook (.xlsx)" });
  await expect(dialog.getByLabel("Include")).toHaveText("Sheets and tables (each table as a sheet)");
  const notes = dialog.getByRole("list", { name: "Changed in Excel" });
  await expect(notes).toContainText('the table formula =SUMIFS(orders[amount],orders[region],"West") is exported as its value "125"');
  await expect(notes).toContainText("2 tables become a sheet each");
  const download = page.waitForEvent("download");
  await dialog.getByRole("button", { name: "Export", exact: true }).click();
  expect((await download).suggestedFilename()).toMatch(/\.xlsx$/);
  ws.close();
});
