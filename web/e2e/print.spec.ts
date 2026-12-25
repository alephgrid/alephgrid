// Printing: the preview, its settings, print areas and page breaks, and that the pages the
// browser prints are the ones the preview shows.

import { expect, test, type Page } from "@playwright/test";
import { Server, choose, goToCell, menuCommand } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

/** A sheet of 120 rows and 4 columns with a title row. */
async function sheetOf(page: Page, name: string) {
  const wb = await server.createWorkbook(name), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Orders" });
  const inputs = [];
  for (let row = 0; row < 120; row++) for (let column = 0; column < 4; column++) inputs.push({ row, column, value: row ? `${column === 0 ? "Item " : ""}${row * (column + 1)}` : ["Name", "Two", "Three", "Four"][column] });
  await ws.call("sheet_set", { sheet: 0, inputs });
  await page.addInitScript(() => {
    try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ }
    // The dialog of the browser cannot be driven: count what would have been printed.
    window.print = () => {
      const root = document.getElementById("print-root")!;
      Object.assign(window, { printed: { pages: root.children.length, text: root.textContent, css: [...document.querySelectorAll("head style")].map((s) => s.textContent).join("\n") } });
      window.dispatchEvent(new Event("afterprint"));
    };
  });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^Orders/ }).click();
  await page.locator(".grid-host").focus();
  return ws;
}
const view = (page: Page) => page.getByRole("dialog", { name: "Print" });
const leaves = (page: Page) => view(page).locator(".print-leaf");
const setup = (ws: { call: (op: string, args: object) => Promise<any> }) => ws.call("sheet_page_setup", { sheet: 0 });

test("the preview follows the settings, prints the same pages, and keeps the settings as one step", async ({ page }) => {
  const ws = await sheetOf(page, "Print");
  await page.keyboard.press("ControlOrMeta+p");
  await expect(leaves(page).first().getByText("Item 1", { exact: true })).toBeVisible();
  const portrait = await leaves(page).count();
  expect(portrait).toBeGreaterThan(1);
  await expect(view(page).getByText(`${portrait} pages at 100%`)).toBeVisible();

  await view(page).getByRole("button", { name: "Landscape" }).click();
  await expect.poll(() => leaves(page).count()).toBeGreaterThan(portrait);
  const pages = await leaves(page).count();
  await view(page).getByLabel("Rows to repeat at top").fill("1");
  await view(page).getByLabel("Rows to repeat at top").press("Tab");
  await choose(view(page).getByRole("combobox", { name: "Footer" }), /^Page 1 of \d+$/);
  await expect(leaves(page).first().getByText(`Page 1 of ${pages}`, { exact: true }).first()).toBeVisible();
  // The title row is on the second page too.
  await leaves(page).nth(1).scrollIntoViewIfNeeded();
  await expect(leaves(page).nth(1).getByText("Name", { exact: true })).toBeVisible();

  await view(page).getByRole("button", { name: "Print", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as any).printed?.pages)).toBe(pages);
  const printed = await page.evaluate(() => (window as any).printed);
  expect(printed.text).toContain("Item 119");
  expect(printed.text).toContain(`Page ${pages} of ${pages}`);
  expect(printed.css).toContain("@page { size: 297mm 210mm; margin: 0; }");
  await expect(page.locator("#print-root")).toHaveCount(0);
  expect(await setup(ws)).toMatchObject({ landscape: true, repeat_rows: { start: 0, count: 1 } });

  await page.keyboard.press("Escape");
  await expect(view(page)).toHaveCount(0);
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await setup(ws)).landscape).toBe(false);
  ws.close();
});

test("rows to repeat take a range, a wrong one says so, a footer is made of parts, and columns fit one page", async ({ page }) => {
  const ws = await sheetOf(page, "Parts");
  await ws.call("sheet_set", { sheet: 0, inputs: Array.from({ length: 12 }, (_, i) => ({ row: 0, column: i + 4, value: `More ${i}` })) });
  await page.reload();
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+p");
  await expect(leaves(page).first().getByText("Item 1", { exact: true })).toBeVisible();
  const rows = view(page).getByLabel("Rows to repeat at top");
  await rows.fill("x"); await rows.press("Tab");
  await expect(rows).toHaveAttribute("aria-invalid", "true");
  await rows.fill("1:2"); await rows.press("Tab");
  await expect(rows).not.toHaveAttribute("aria-invalid", "true");
  await choose(view(page).getByRole("combobox", { name: "Footer" }), "Custom");
  await view(page).getByLabel("Footer, left").fill("Draft ");
  await view(page).getByRole("button", { name: "Insert a field at the left of the footer" }).click();
  await page.getByRole("menuitem", { name: /page number/i }).first().click();
  await expect(leaves(page).first().getByText("Draft 1", { exact: true })).toBeVisible();
  await view(page).getByRole("button", { name: "Fit all columns on one page" }).click();
  await view(page).getByRole("button", { name: "Print", exact: true }).click();
  await expect.poll(async () => (await setup(ws)).repeat_rows).toEqual({ start: 0, count: 2 });
  expect((await setup(ws)).footer.left).toBe("Draft {page}");
  ws.close();
});

test("a print area and page breaks are set from the menus and show in the preview", async ({ page }) => {
  const ws = await sheetOf(page, "Areas");
  await goToCell(page, "A1:B10");
  await menuCommand(page, "File", "Set print area");
  await expect.poll(async () => (await setup(ws)).area).toEqual({ row: 0, column: 0, rows: 10, columns: 2 });
  await goToCell(page, "B5");
  await menuCommand(page, "Insert", "Page break above row");
  await expect.poll(async () => (await setup(ws)).row_breaks).toEqual([4]);

  await menuCommand(page, "View", "Page-break preview");
  await expect(page.locator(".page-breaks").getByText("2 pages at 100%")).toBeVisible();
  await expect(page.locator(".page-break.rows.set:visible")).toHaveCount(1);
  await page.locator(".page-breaks").getByRole("button", { name: "Close" }).click();

  await menuCommand(page, "File", "Print…");
  await expect(leaves(page)).toHaveCount(2);
  await expect(leaves(page).first().getByText("Item 9", { exact: true })).toHaveCount(0);
  await choose(view(page).getByRole("combobox", { name: "What to print" }), "Current sheet");
  await expect.poll(() => leaves(page).count()).toBeGreaterThan(2);
  await view(page).getByRole("button", { name: "Cancel" }).click();

  await menuCommand(page, "Insert", "Remove page break above row");
  await expect.poll(async () => (await setup(ws)).row_breaks).toEqual([]);
  await menuCommand(page, "File", "Clear print area");
  await expect.poll(async () => (await setup(ws)).area).toBeNull();
  ws.close();
});

test("too many rows are refused, and the selection can be printed instead", async ({ page }) => {
  const wb = await server.createWorkbook("Large"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "big", sql: "SELECT i, i * 2 AS twice FROM range(60000) t(i)" });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^big/ }).click();
  await goToCell(page, "A1:B20");
  await page.keyboard.press("ControlOrMeta+p");
  await expect(view(page).getByText("“big” has more than 50,000 rows, the most that can be printed at once.")).toBeVisible();
  await expect(view(page).getByRole("button", { name: "Print", exact: true })).toBeDisabled();
  await view(page).getByRole("button", { name: /^Print the selection instead/ }).click();
  await expect(leaves(page)).toHaveCount(1);
  ws.close();
});
