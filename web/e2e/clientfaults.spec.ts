// Faults that people met in the 0.6.0 tests: find and replace on a Table, the fields of a pivot after
// the workbook is opened again, menus and dialogs in narrow windows, names, counts, and formulas
// that showed before their result.

import { expect, test, type Page } from "@playwright/test";
import { Server, choose, goToCell, menuCommand, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
const connected: { close(): void }[] = [];
test.afterEach(() => { for (const ws of connected.splice(0)) ws.close(); });

async function setUp(page: Page, name: string, fill: (ws: WsClient) => Promise<unknown>): Promise<{ wb: string; ws: WsClient }> {
  const wb = await server.createWorkbook(name), ws = await server.connect(wb);
  connected.push(ws);
  await fill(ws);
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText(/^[A-Z]+\d+$/);
  return { wb, ws };
}
const table = (rows: number, columns: string) => (ws: WsClient) => ws.call("create_table_from_query", { name: "orders", sql: `SELECT ${columns} FROM range(1, ${rows + 1}) r(i) ORDER BY i` });
const REGIONS = "i AS id, CASE WHEN i % 4 = 0 THEN 'North' ELSE 'South' END AS region, 'South ' || i AS customer";

async function replaceBar(page: Page) {
  await page.keyboard.press("ControlOrMeta+Shift+h");
  const bar = page.locator(".find-bar");
  await bar.getByRole("searchbox", { name: "Find" }).fill("South");
  await bar.getByRole("textbox", { name: "Replace with" }).fill("East");
  return bar;
}

test("find on a Table keeps to the selection, and Replace changes one match of it", async ({ page }) => {
  const { wb } = await setUp(page, "Selection", table(12, REGIONS));
  await goToCell(page, "B2:B5");
  const bar = await replaceBar(page), scope = bar.getByRole("combobox", { name: "Search in" });
  await expect(scope).toHaveText("Selection (B2:B5)");
  await expect(bar.getByRole("status")).toHaveText("3 matches");
  // The server replaces a whole column, so that is not offered for a part of one, and says so.
  await expect(bar.getByRole("button", { name: "Replace all" })).toBeDisabled();
  await expect(bar).toContainText("Replace all works on a whole column");
  await bar.getByRole("button", { name: "Replace", exact: true }).click();
  await expect(bar.getByRole("status")).toHaveText("2 matches");
  const csv = await server.exportCsv(wb, { table: "orders" });
  expect(csv.match(/,East,/g)).toHaveLength(1);
  expect(csv).toContain("1,East,South 1");
  // The whole table is one choice away; it has every column.
  await choose(scope, "This table");
  await expect(bar.getByRole("status")).toHaveText("20 matches");
  await expect(bar.getByRole("button", { name: "Replace all" })).toBeEnabled();
});

test("the replace row says what it works in, and its limit before it is pressed", async ({ page }) => {
  await setUp(page, "Limit", table(20_000, REGIONS));
  await goToCell(page, "B2");
  const bar = await replaceBar(page);
  await expect(bar).toContainText("Replace works in text columns: region, customer.");
  await expect(bar).toContainText("at most 10,000 cells at once");
  await bar.getByRole("button", { name: "Preview" }).click();
  await expect(bar.getByRole("status")).toHaveText("15,000 cells match in region");
  await expect(bar).toContainText("15,000 cells match, and at most 10,000 can be replaced at once.");
  await expect(bar.getByRole("button", { name: "Replace all" })).toBeDisabled();
  await expect(bar.getByRole("button", { name: "Replace", exact: true })).toBeEnabled();
});

test("a Table without text columns says why nothing can be replaced", async ({ page }) => {
  await setUp(page, "Numbers", table(5, "i AS id, i * 2 AS amount"));
  const bar = await replaceBar(page);
  await expect(bar).toContainText("Replace works in text columns, and this table has none.");
  await expect(bar.getByRole("button", { name: "Replace", exact: true })).toBeDisabled();
});

const PIVOT = { row: 0, column: 0, spec: { source: { from: "table", table: "orders" }, rows: [{ column: "region", sort: { descending: false } }], columns: [], values: [{ aggregate: "sum", column: "id", show: "plain" }], filters: [], subtotals: true, total_row: true, total_column: true, slicers: true } };

test("selecting a pivot brings its fields back after the workbook is opened again", async ({ page }) => {
  await setUp(page, "Pivot", async (ws) => { await table(12, REGIONS)(ws); await ws.call("pivot_create", PIVOT); });
  const panel = page.getByText("Pivot table fields", { exact: true }), tab = page.getByRole("tab", { name: /^Pivot/ });
  await tab.click();
  await goToCell(page, "B2");
  await expect(panel).toBeVisible();
  // Closed by hand it stays closed, until the workbook is opened again.
  await page.locator(".right-panel, aside").filter({ has: panel }).getByRole("button", { name: /^Close/ }).first().click();
  await expect(panel).toBeHidden();
  await goToCell(page, "B3");
  await page.waitForTimeout(300);
  await expect(panel).toBeHidden();
  await page.reload();
  await tab.click();
  await goToCell(page, "B2");
  await expect(panel).toBeVisible();
});

test("in a narrow window a submenu opens under its item and covers nothing", async ({ page }) => {
  await page.setViewportSize({ width: 460, height: 760 });
  await setUp(page, "Narrow", (ws) => ws.call("sheet_create", { name: "S" }));
  await page.waitForTimeout(300);
  await page.mouse.click(170, 340, { button: "right" });
  const menu = page.locator(".menu").first(), item = menu.locator(":scope > [aria-haspopup=menu]").first(), sub = page.locator(".menu-under");
  await item.click();
  await expect(sub).toBeVisible();
  const [a, b, next] = await Promise.all([item.boundingBox(), sub.boundingBox(), menu.locator(":scope > .menu-under ~ .menu-item").first().boundingBox()]);
  expect(b!.y).toBeGreaterThanOrEqual(a!.y + a!.height - 1);
  expect(next!.y).toBeGreaterThanOrEqual(b!.y + b!.height - 1);
  expect(b!.x + b!.width).toBeLessThanOrEqual(460);
  // The keys go in and out as they do beside the menu.
  await item.click();
  await expect(sub).toBeHidden();
  await item.focus();
  await page.keyboard.press("ArrowRight");
  await expect(sub.locator(".menu-item").first()).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(sub.locator(".menu-item").nth(1)).toBeFocused();
  await page.keyboard.press("ArrowLeft");
  await expect(sub).toBeHidden();
  await expect(item).toBeFocused();
});

const csv = { name: "orders.csv", mimeType: "text/csv", buffer: Buffer.from(`id,region,customer,amount,total_after_tax\n${Array.from({ length: 12 }, (_, i) => `${i + 1},north,C ${i},${i % 3 ? 252 : 252.5},${i * 1000}`).join("\n")}\n`) };

test("Get data keeps the chosen file while another source is looked at", async ({ page }) => {
  await setUp(page, "Keep", (ws) => ws.call("sheet_create", { name: "S" }));
  await page.getByRole("button", { name: "Get data", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await dialog.locator("input[type=file]").setInputFiles(csv);
  await dialog.getByRole("textbox", { name: "Table name" }).fill("kept");
  // The first rows are written as the table will write them.
  await expect(dialog.locator(".gd-preview tbody tr").first()).toContainText("252.5");
  await expect(dialog.locator(".gd-preview tbody tr").nth(1)).toContainText("252.0");
  await dialog.getByRole("tab", { name: "Paste" }).click();
  await expect(dialog.locator(".gd-preview")).toBeHidden();
  await dialog.getByRole("tab", { name: "File", exact: true }).click();
  await expect(dialog.getByRole("textbox", { name: "Table name" })).toHaveValue("kept");
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  await expect(page.getByRole("tab", { name: /^kept/ })).toBeVisible();
});

test("the sources of Get data are whole, and a list of types stays within the dialog", async ({ page }) => {
  await page.setViewportSize({ width: 720, height: 760 });
  await setUp(page, "Sources", (ws) => ws.call("sheet_create", { name: "S" }));
  await page.getByRole("button", { name: "Get data", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Get data" });
  const cut = () => dialog.getByRole("tablist").evaluate((l) => l.scrollWidth - l.clientWidth);
  expect(await cut()).toBeLessThanOrEqual(1);
  await dialog.locator("input[type=file]").setInputFiles(csv);
  await dialog.locator(".gd-preview th .select").last().click();
  const [list, box] = await Promise.all([page.getByRole("listbox").boundingBox(), dialog.boundingBox()]);
  expect(list!.x + list!.width).toBeLessThanOrEqual(box!.x + box!.width);
  expect(list!.y).toBeGreaterThanOrEqual(0);
  expect(list!.y + list!.height).toBeLessThanOrEqual(760);
});

test("new sheets and new workbooks get names that can be told apart", async ({ page }) => {
  await setUp(page, "Names", (ws) => ws.call("sheet_create", { name: "Sheet1" }));
  await page.getByRole("button", { name: "New sheet", exact: true }).click();
  await page.getByRole("menuitem", { name: /^New sheet/ }).click();
  await expect(page.getByRole("tab", { name: "Sheet2", exact: true })).toBeVisible();
  await server.createWorkbook("Untitled workbook");
  await page.goto(server.url);
  await page.getByRole("button", { name: "New workbook" }).click();
  await expect(page.getByRole("dialog", { name: "New workbook" }).getByRole("textbox", { name: "Name" })).toHaveValue("Untitled workbook 2");
});

test("a formula never shows in its cell before its result", async ({ page }) => {
  // From the moment the formula is sent to be saved, the server's answers are held back, so that
  // what the cell says meanwhile can be read.
  let release = () => {}, sent = false;
  const held = new Promise<void>((ok) => { release = ok; });
  await page.routeWebSocket(/\/ws\//, (ws) => {
    const up = ws.connectToServer();
    ws.onMessage((m) => { if (String(m).includes('"op":"sheet_set"') && String(m).includes("=40+2")) sent = true; up.send(m); });
    up.onMessage(async (m) => { if (sent) await held; ws.send(m); });
  });
  await setUp(page, "Formula", async (ws) => { await ws.call("sheet_create", { name: "S" }); await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "7" }] }); });
  const cell = page.locator(".grid-host [role=gridcell][aria-selected=true]");
  await goToCell(page, "A1");
  await expect(cell).toContainText("7");
  await page.keyboard.type("=40+2");
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowUp");
  await expect.poll(() => sent).toBe(true);
  await expect(cell).toContainText("7");
  await expect(cell).not.toContainText("=40");
  release();
  await expect(cell).toContainText("42");
});

test("inside the brackets of a table formula only columns are suggested", async ({ page }) => {
  await setUp(page, "Suggest", async (ws) => { await table(3, REGIONS)(ws); await ws.call("sheet_create", { name: "S" }); });
  await page.getByRole("tab", { name: /^S/ }).click();
  const offered = page.getByRole("region", { name: "Function suggestions" });
  for (const formula of ["=COUNTIF(orders[re", "=SUM(orders[[#This Row],[re"]) {
    await goToCell(page, "C3");
    await page.keyboard.type(formula);
    await expect(offered).toHaveText("region");
    for (let i = 0; i < 3; i++) await page.keyboard.press("Escape");
  }
  await goToCell(page, "C3");
  await page.keyboard.type("=SUM([re");
  await page.waitForTimeout(300);
  await expect(offered).toBeHidden();
});

test("the footer stays on one line at 600 px, with the open sheet's whole name", async ({ page }) => {
  await page.setViewportSize({ width: 600, height: 600 });
  await setUp(page, "Footer", async (ws) => { await ws.call("sheet_create", { name: "Sheet1" }); await table(1000, "i AS id, i * 1.5 AS amount")(ws); });
  await page.getByRole("tab", { name: /^orders/ }).click();
  await goToCell(page, "B2:B400");
  await expect(page.locator(".footer .stats")).toContainText("Sum");
  expect((await page.locator(".footer").boundingBox())!.height).toBeLessThan(40);
  const cut = await page.locator(".tab.active").evaluate((t) => { const a = t.getBoundingClientRect(), b = t.parentElement!.getBoundingClientRect(); return Math.max(b.left - a.left, a.right - b.right); });
  expect(cut).toBeLessThanOrEqual(1);
});

test("a screen reader hears a number as the cell shows it", async ({ page }) => {
  await setUp(page, "Label", async (ws) => { await ws.call("sheet_create", { name: "S" }); await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "62666510.429999687" }] }); });
  await goToCell(page, "A1");
  const cell = page.locator(".grid-host [role=gridcell][aria-selected=true]");
  await expect(cell).toContainText("62666510");
  await expect(cell).not.toContainText("429999687");
});

/** Hold back the answers to `op` for a while, once `after` was sent. */
async function slowAnswers(page: Page, op: string, after: string): Promise<void> {
  await page.routeWebSocket(/\/ws\//, (ws) => {
    const up = ws.connectToServer(), ids = new Set<number>();
    let slow = false;
    ws.onMessage((m) => {
      const x = JSON.parse(String(m)) as { id: number; op: string };
      if (x.op === after) slow = true;
      if (slow && x.op === op) ids.add(x.id);
      up.send(m);
    });
    up.onMessage((m) => {
      const late = typeof m === "string" && ids.has((JSON.parse(m) as { id: number }).id);
      if (late) setTimeout(() => ws.send(m), 600); else ws.send(m);
    });
  });
}
const firstCell = async (ws: WsClient) => (await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 1, column_count: 1 })).rows[0]?.[0]?.[0];

test("Undo of a replacement is offered when it can be pressed", async ({ page }) => {
  await slowAnswers(page, "sheet_find", "sheet_replace");
  const { ws } = await setUp(page, "Undo", async (w) => { await w.call("sheet_create", { name: "S" }); await w.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "South" }] }); });
  const bar = await replaceBar(page);
  await bar.getByRole("button", { name: "Replace all" }).click();
  await expect.poll(() => firstCell(ws)).toBe("East");
  await bar.getByRole("button", { name: "Undo replace" }).click();
  await expect.poll(() => firstCell(ws)).toBe("South");
});

test("new checkboxes answer to Space as soon as they are said to be there", async ({ page }) => {
  await slowAnswers(page, "sheet_fetch", "sheet_checkboxes");
  const { ws } = await setUp(page, "Checkbox", (w) => w.call("sheet_create", { name: "S" }));
  await page.locator(".grid-host").focus();
  await menuCommand(page, "Insert", "Checkbox");
  await expect(page.getByText("Checkboxes added")).toBeVisible();
  await page.keyboard.press("Space");
  await expect.poll(() => firstCell(ws)).toBe("TRUE");
});
