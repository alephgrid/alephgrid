// A Table on the sheet: column formats and colour rules, the total row, slicers, and ordinary
// cells made into a Table and back.

import { expect, test, type Page } from "@playwright/test";
import { Server, choose, goToCell, menuCommand } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

async function setUp(page: Page) {
  const wb = await server.createWorkbook("Look"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "orders", sql: "SELECT i AS id, CASE WHEN i % 3 = 0 THEN 'north' ELSE 'south' END AS region, (i * 10)::DOUBLE AS amount FROM range(1, 31) r(i)" });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /orders/ }).click();
  return { ws, look: () => ws.call("presentation", { table: "orders" }) };
}
const tableMenu = async (page: Page, item: string) => {
  await page.locator(".table-chip").click();
  await page.getByRole("menuitem", { name: item }).or(page.getByRole("menuitemradio", { name: item })).or(page.getByRole("menuitemcheckbox", { name: item })).first().click();
};

test("a column takes text formats and a colour rule, each one undo step", async ({ page }) => {
  const { ws, look } = await setUp(page);
  await goToCell(page, "C3");
  await page.locator(".grid-host").press("ControlOrMeta+b");
  await expect.poll(async () => (await look()).styles?.amount?.b ?? false).toBe(true);
  await menuCommand(page, "Format", /^Conditional formatting…/);
  const panel = page.getByRole("complementary", { name: "Conditional formatting" });
  await choose(panel.getByRole("combobox", { name: "Condition", exact: true }), "Top values");
  await panel.getByLabel("How many, such as 10 or 5%").fill("3");
  await panel.getByRole("button", { name: "Add rule" }).click();
  await expect(panel.locator(".side-rules")).toContainText("Highest 3");
  expect((await look()).colors).toMatchObject([{ column: "amount", condition: "top", value: "3" }]);
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await look()).colors ?? []).toEqual([]);
  expect((await look()).styles.amount.b).toBe(true);
  ws.close();
});

test("the total row follows the filter and the choice of function", async ({ page }) => {
  const { ws } = await setUp(page);
  await tableMenu(page, "Total row");
  const total = page.getByRole("button", { name: /of amount/ });
  await expect(total).toHaveAccessibleName("Sum 4,650, total of amount");
  await ws.call("table_view_set", { table: "orders", sort: [], filters: [{ column: "region", op: "eq", value: "north" }], base_view_rev: (await ws.call("sheets"))[0].tables[0].view_rev });
  await expect(total).toHaveAccessibleName("Sum 1,650, total of amount");
  await total.click();
  await page.getByRole("menu", { name: "Total of amount" }).getByText("Max", { exact: true }).click();
  await expect(page.getByRole("button", { name: "Max 300, total of amount" })).toBeVisible();
  ws.close();
});

test("a slicer filters its table and is one undo step", async ({ page }) => {
  const { ws } = await setUp(page);
  await goToCell(page, "B2");
  await menuCommand(page, "Insert", /^Slicer…/);
  await page.getByRole("button", { name: "Insert slicer" }).click();
  const slicer = page.getByRole("region", { name: "Slicer: region of orders" });
  await slicer.getByRole("button", { name: /^north/ }).click();
  await expect.poll(async () => (await ws.call("sheets"))[0].tables[0].row_count).toBe(10);
  await expect(slicer.getByRole("button", { name: /^north/ })).toHaveAttribute("aria-pressed", "true");
  await slicer.getByRole("button", { name: "Clear the filter on region" }).click();
  await expect.poll(async () => (await ws.call("sheets"))[0].tables[0].row_count).toBe(30);
  await slicer.focus();
  await page.keyboard.press("ArrowDown");
  await expect.poll(async () => (await ws.call("sheet_slicers", { sheet: 0 }))[0].place.row).toBe(2);
  await page.keyboard.press("Delete");
  await expect(slicer).toHaveCount(0);
  await page.keyboard.press("ControlOrMeta+z");
  await expect(slicer).toBeVisible();
  ws.close();
});

test("each new slicer stands clear of the others", async ({ page }) => {
  const { ws } = await setUp(page);
  for (const column of ["region", "id", "amount"]) {
    await goToCell(page, "B2");
    await menuCommand(page, "Insert", /^Slicer…/);
    await choose(page.getByRole("dialog").getByRole("combobox", { name: "Column" }), column);
    await page.getByRole("button", { name: "Insert slicer" }).click();
    await expect(page.getByRole("region", { name: `Slicer: ${column} of orders` })).toBeVisible();
  }
  const boxes = await Promise.all(["region", "id", "amount"].map(async (c) => (await page.getByRole("region", { name: `Slicer: ${c} of orders` }).boundingBox())!));
  for (let i = 1; i < 3; i++) expect(boxes[i].x).toBeGreaterThanOrEqual(boxes[i - 1].x + boxes[i - 1].width);
  // Two values need less room than thirty.
  expect(boxes[0].height).toBeLessThan(boxes[1].height);
  ws.close();
});

test("insert and delete cells over a table are its rows", async ({ page }) => {
  const { ws } = await setUp(page);
  const count = async () => (await ws.call("sheets"))[0].tables[0].row_count;
  await goToCell(page, "B3:C4");
  await menuCommand(page, "Edit", /^Insert table rows above/);
  await expect.poll(count).toBe(32);
  await expect(page.locator(".toast")).toContainText("2 rows inserted in the table “orders”.");
  await goToCell(page, "B3:C4");
  await page.locator(".grid-host").press("ControlOrMeta+-");
  await expect.poll(count).toBe(30);
  // The empty rows went, not the ones with values.
  await goToCell(page, "A4");
  await expect(page.getByRole("gridcell")).toHaveText("3");
  ws.close();
});

test("a table takes the look chosen for it, and one Undo takes all of it back", async ({ page }) => {
  const { ws } = await setUp(page);
  await ws.call("sheet_create", { name: "Plain" });
  await ws.call("sheet_set", { sheet: 1, inputs: [["item", "price"], ["pen", "1.5"], ["ink", "8"]].flatMap((r, row) => r.map((value, column) => ({ row: row + 3, column, value }))) });
  await page.getByRole("tab", { name: /Plain/ }).click();
  await goToCell(page, "A5");
  await menuCommand(page, "Format", /^Format as table…/);
  const dialog = page.getByRole("dialog", { name: "Format as table" });
  await expect(dialog).toContainText("The table goes on a new sheet");
  await dialog.getByLabel("Table name").fill("things");
  await dialog.getByRole("radio", { name: "Banded", exact: true }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(dialog.getByRole("radio", { name: "Strong header" })).toHaveAttribute("aria-checked", "true");
  await dialog.getByRole("button", { name: "Create table" }).click();
  await expect.poll(async () => (await ws.call("presentation", { table: "things" }).catch(() => ({}))).style).toBe("accent");
  await expect(page.getByRole("button", { name: "Go back to Plain" })).toBeVisible();
  await page.locator(".toast").getByRole("button", { name: "Undo" }).click();
  await expect.poll(async () => (await ws.call("sheets")).flatMap((s: any) => s.tables ?? []).map((t: any) => t.name)).toEqual(["orders"]);
  ws.close();
});

test("cells become a table in place, and a table becomes cells", async ({ page }) => {
  const { ws } = await setUp(page);
  await ws.call("sheet_create", { name: "Plain" });
  await ws.call("sheet_set", { sheet: 1, inputs: [["item", "price"], ["pen", "1.5"], ["ink", "8"]].flatMap((r, row) => r.map((value, column) => ({ row, column, value }))) });
  await page.getByRole("tab", { name: /Plain/ }).click();
  await goToCell(page, "A2");
  await menuCommand(page, "Format", /^Format as table…/);
  await page.getByLabel("Table name").fill("things");
  await page.getByRole("button", { name: "Create table" }).click();
  await expect(page.locator(".table-chip")).toContainText("things");
  expect((await ws.call("sheets"))[1].tables[0]).toMatchObject({ name: "things", row_count: 2 });
  await tableMenu(page, "Convert to range…");
  await page.getByRole("button", { name: "Convert", exact: true }).click();
  await expect.poll(async () => (await ws.call("sheets"))[1].tables ?? []).toEqual([]);
  const block = await ws.call("sheet_fetch", { sheet: 1, row_start: 0, row_count: 3, column_start: 0, column_count: 2 });
  expect(JSON.stringify(block)).toContain("ink");
  await expect(page.locator(".grid-host")).toBeFocused();
  // Each is one undo step: the table comes back whole, then the cells it was made from.
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await ws.call("sheets"))[1].tables?.[0]?.name).toBe("things");
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await ws.call("sheets"))[1].tables ?? []).toEqual([]);
  await page.keyboard.press("ControlOrMeta+Shift+z");
  await expect.poll(async () => (await ws.call("sheets"))[1].tables?.[0]?.name).toBe("things");
  ws.close();
});
