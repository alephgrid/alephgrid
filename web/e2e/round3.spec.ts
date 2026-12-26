// Faults that two reviews found in 0.6.0: where the keyboard is after a sheet tab, a rename, a
// question or an import; entries that were refused or left in the formula bar and lost; counts and
// messages that were wrong; and what a screen reader was not told.

import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { Server, choose, getFile, goToCell, menuCommand, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
const connected: { close(): void }[] = [];
test.afterEach(() => { for (const ws of connected.splice(0)) ws.close(); });

async function setUp(page: Page, name: string, fill: (ws: WsClient) => Promise<unknown>): Promise<WsClient> {
  const wb = await server.createWorkbook(name), ws = await server.connect(wb);
  connected.push(ws);
  await fill(ws);
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText(/^[A-Z]+\d+$/);
  return ws;
}
const sheets = (...names: string[]) => async (ws: WsClient) => { for (const name of names) await ws.call("sheet_create", { name }); };
const orders = (ws: WsClient) => ws.call("create_table_from_query", { name: "orders", sql: "SELECT i::INTEGER AS id, CASE WHEN i % 2 = 0 THEN 'North' ELSE 'South' END AS region, i * 1.5 AS amount FROM range(1, 13) r(i) ORDER BY i" });

const tab = (page: Page, name: string) => page.getByRole("tab", { name, exact: true });
const grid = (page: Page, name: string) => page.getByRole("grid", { name: `Sheet ${name}` });
const bar = (page: Page) => page.locator(".formula-input");
const at = (page: Page) => page.locator(".cell-ref");
const editor = (page: Page) => page.locator(".grid-editor");
const cell = async (ws: WsClient, sheet: number, row: number, column: number) =>
  (await ws.call("sheet_fetch", { sheet, row_start: row, row_count: 1, column_count: 8 })).rows[0]?.[column]?.[0] ?? null;

/** Press a cell of a sheet with columns of the usual width. */
async function pressCell(page: Page, column: number, row: number) {
  const host = page.locator(".grid-host"), box = (await host.boundingBox())!;
  await page.mouse.click(box.x + 60 + 100 * column + 50, box.y + 24 + 24 * row + 12);
}

test("after a tab, a rename and the list of sheets, what is typed goes to the cells", async ({ page }) => {
  const ws = await setUp(page, "Keyboard", sheets("One", "Two", "Three"));
  await tab(page, "Two").click();
  await expect(grid(page, "Two")).toBeFocused();
  await page.keyboard.type("typed");
  await page.keyboard.press("Enter");
  await expect.poll(() => cell(ws, 1, 0, 0)).toBe("typed");
  await tab(page, "Three").click();
  await expect(grid(page, "Three")).toBeFocused();
  await page.keyboard.press("ControlOrMeta+f");
  await expect(page.getByRole("searchbox", { name: "Find" })).toBeFocused();
  await page.keyboard.press("Escape");

  await tab(page, "Three").click({ button: "right" });
  await page.getByRole("menuitem", { name: /^Rename/ }).first().click();
  await page.getByRole("dialog").getByRole("textbox", { name: "Name" }).fill("Last");
  await page.keyboard.press("Enter");
  await expect(tab(page, "Last")).toBeVisible();
  await expect(grid(page, "Last")).toBeFocused();

  await page.getByRole("button", { name: "All sheets" }).click();
  await page.getByRole("dialog").getByText("One", { exact: true }).click();
  await expect(grid(page, "One")).toBeFocused();
});

test("the arrows stay in the row of tabs, and Enter goes to the cells", async ({ page }) => {
  await setUp(page, "Tabs by keyboard", sheets("One", "Two", "Three"));
  await tab(page, "One").focus();
  await page.keyboard.press("ArrowRight");
  await expect(grid(page, "Two")).toBeVisible();
  await expect(tab(page, "Two")).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(grid(page, "Three")).toBeVisible();
  await expect(tab(page, "Three")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(grid(page, "Three")).toBeFocused();
});

test("F6 goes from part to part of the window", async ({ page }) => {
  await setUp(page, "Parts", sheets("One", "Two"));
  await grid(page, "One").focus();
  await page.keyboard.press("F6");
  await expect(tab(page, "One")).toBeFocused();
  await page.keyboard.press("F6");
  expect(await page.evaluate(() => !!document.activeElement?.closest(".toolbar"))).toBe(true);
  await page.keyboard.press("F6");
  await expect(bar(page)).toBeFocused();
  await page.keyboard.press("F6");
  await expect(grid(page, "One")).toBeFocused();
  await page.keyboard.press("Shift+F6");
  await expect(bar(page)).toBeFocused();
});

test("every value that does not fit the type is counted and marked", async ({ page }) => {
  await setUp(page, "Misfits", sheets("S"));
  const values = Array.from({ length: 20 }, (_, i) => (i % 7 === 3 ? "2026-01-05" : ["North", "South", "East", "West"][i % 4]));
  const dialog = await getFile(page, { name: "regions.csv", mimeType: "text/csv", buffer: Buffer.from(`id,region\n${values.map((v, i) => `${i + 1},${v}`).join("\n")}\n`) });
  await choose(dialog.getByRole("combobox", { name: "Type of region" }), "Date");
  await expect(dialog.locator("caption")).toContainText("17 of them do not fit the type chosen for region");
  await expect(dialog.locator("td.gd-misfit")).toHaveCount(17);
});

test("a formula that reads too much gives the number that is over the limit", async ({ page }) => {
  await setUp(page, "Too much", async (ws) => {
    await ws.call("create_table_from_query", { name: "big_orders", sql: "SELECT i AS a, i AS b FROM range(60000) r(i)" });
    await sheets("Calc")(ws);
  });
  await tab(page, "Calc").click();
  await expect(grid(page, "Calc")).toBeVisible();
  await grid(page, "Calc").focus();
  await page.keyboard.type("=SUMPRODUCT(big_orders[a],big_orders[b])");
  await page.keyboard.press("Enter");
  const problem = page.locator(".formula-problem");
  await expect(problem).toContainText("120,000 cells");
  await expect(problem).toContainText("more than the 100,000");
  await expect(problem).not.toContainText("60,000 cells");
});

test("Refresh all names the pivot table that could not be refreshed", async ({ page }) => {
  await setUp(page, "Refresh", async (ws) => {
    await orders(ws);
    await ws.call("pivot_create", { row: 0, column: 0, spec: { source: { from: "table", table: "orders" }, rows: [{ column: "region" }], columns: [], values: [{ column: "amount", aggregate: "sum" }], filters: [], subtotals: true, total_row: true, total_column: true, slicers: false } });
    await ws.call("drop_table", { table: "orders" });
  });
  await menuCommand(page, "Data", /^Refresh all/);
  const told = page.locator(".toast").filter({ hasText: "Not refreshed" });
  await expect(told).toContainText("the pivot table on Pivot");
  await expect(told).toContainText('"orders" it reads was deleted');
  await expect(told).toHaveClass(/error/);
  await expect(page.getByText("1 of 1 refreshed")).toHaveCount(0);
});

test("a value that a table refuses stays in its cell with the reason, and Escape brings the old one back", async ({ page }) => {
  await setUp(page, "Refused", orders);
  await goToCell(page, "A3");
  await expect(bar(page)).toHaveValue("2");
  await page.keyboard.type("abc");
  await page.keyboard.press("Enter");
  const problem = page.locator(".formula-problem");
  await expect(problem).toContainText("Not saved:");
  await expect(problem).toContainText("press Escape to discard it");
  await expect(editor(page)).toHaveValue("abc");
  await expect(editor(page)).toBeFocused();
  await expect(bar(page)).toHaveValue("abc");
  await expect(at(page)).toHaveText("A3");
  await page.keyboard.press("Escape");
  await expect(problem).toBeHidden();
  await expect(bar(page)).toHaveValue("2");
  // Corrected instead of discarded: saved.
  await page.keyboard.type("abc");
  await page.keyboard.press("Enter");
  await expect(editor(page)).toHaveValue("abc");
  await editor(page).fill("77");
  await page.keyboard.press("Enter");
  await expect(at(page)).toHaveText("A4");
  await goToCell(page, "A3");
  await expect(bar(page)).toHaveValue("77");
  await expect.poll(async () => server.exportCsv(new URL(page.url()).pathname.split("/")[2], { table: "orders" })).toContain("77,North");
  // A formula that cannot be read is kept the same way.
  await goToCell(page, "A5");
  await page.keyboard.type("=SUM(");
  await page.keyboard.type(")(");
  await page.keyboard.press("Enter");
  await expect(problem).toBeVisible();
  await expect(at(page)).toHaveText("A5");
  await expect(editor(page)).toHaveValue("=SUM()(");
});

test("what is typed in the formula bar is saved by Tab, Shift+Tab and a click on a cell", async ({ page }) => {
  const ws = await setUp(page, "Bar", sheets("One"));
  await bar(page).click();
  await page.keyboard.type("by tab");
  await page.keyboard.press("Tab");
  await expect(at(page)).toHaveText("B1");
  await expect(grid(page, "One")).toBeFocused();
  await expect.poll(() => cell(ws, 0, 0, 0)).toBe("by tab");

  await bar(page).click();
  await page.keyboard.type("by shift tab");
  await page.keyboard.press("Shift+Tab");
  await expect(at(page)).toHaveText("A1");
  await expect.poll(() => cell(ws, 0, 0, 1)).toBe("by shift tab");
  await expect(bar(page)).toHaveValue("by tab");

  await goToCell(page, "A3");
  await bar(page).click();
  await page.keyboard.type("by click");
  await pressCell(page, 2, 5);
  await expect(at(page)).toHaveText("C6");
  await expect.poll(() => cell(ws, 0, 2, 0)).toBe("by click");
  expect(await cell(ws, 0, 5, 2)).toBeNull();
  await expect(bar(page)).toHaveValue("");

  // Where a formula wants a cell, the click gives it one: nothing is saved yet.
  await bar(page).click();
  await page.keyboard.type("=LEN(");
  await pressCell(page, 0, 2);
  await expect(bar(page)).toHaveValue("=LEN(A3");
  await page.keyboard.press("Tab");
  await expect.poll(() => cell(ws, 0, 5, 2)).toBe("8");
  await expect(at(page)).toHaveText("D6");

  // Escape still throws away what was typed, and with nothing typed Tab leaves the bar.
  await bar(page).click();
  await page.keyboard.type("no");
  await page.keyboard.press("Escape");
  await bar(page).focus();
  await page.keyboard.press("Shift+Tab");
  await expect(bar(page)).not.toBeFocused();
  expect(await cell(ws, 0, 5, 3)).toBeNull();
});

test("an entry of the formula bar that is refused is there again with its reason", async ({ page }) => {
  await setUp(page, "Bar refused", async (ws) => { await orders(ws); await sheets("Calc")(ws); });
  await goToCell(page, "A3");
  await bar(page).fill("abc");
  await page.keyboard.press("Tab");
  const problem = page.locator(".formula-problem");
  await expect(problem).toContainText("Not saved:");
  await expect(bar(page)).toHaveValue("abc");
  await expect(bar(page)).toBeFocused();
  await expect(at(page)).toHaveText("A3");
  await page.keyboard.press("Escape");
  await expect(bar(page)).toHaveValue("2");

  await tab(page, "Calc").click();
  await expect(grid(page, "Calc")).toBeFocused();
  await bar(page).fill("=SUM(A1:A2)+*2");
  // The bar waits for what the cell of the sheet just opened holds.
  await expect(bar(page)).toHaveValue("=SUM(A1:A2)+*2");
  await pressCell(page, 3, 6);
  await expect(problem).toBeVisible();
  await expect(bar(page)).toHaveValue("=SUM(A1:A2)+*2");
  await expect(at(page)).toHaveText("A1");
});

test("the state of saving is read out when it changes, and when it is saved again", async ({ page }) => {
  await setUp(page, "Read out", sheets("One"));
  const said = page.getByTestId("save-announcer");
  await expect(said).toHaveAttribute("role", "status");
  // An ordinary save is not worth a word.
  await grid(page, "One").focus();
  await page.keyboard.type("1");
  await page.keyboard.press("Enter");
  await expect(page.locator(".status-text")).toHaveText("Saved");
  await expect(said).toHaveText("");
  await said.evaluate((n) => {
    const heard: string[] = (window as unknown as { heard: string[] }).heard = [];
    new MutationObserver(() => heard.push(n.textContent!)).observe(n, { childList: true, characterData: true, subtree: true });
  });
  await server.stop("SIGTERM");
  await expect(page.locator(".status-dot.status-closed")).toBeVisible();
  await page.keyboard.type("2");
  await page.keyboard.press("Enter");
  await expect(said).toContainText("Not saved yet: reconnecting");
  await page.keyboard.type("3");
  await page.keyboard.press("Enter");
  await server.start();
  await expect(said).toHaveText("Connected again. Your changes are saved.", { timeout: 30_000 });
  const heard = await page.evaluate(() => (window as unknown as { heard: string[] }).heard);
  expect(heard.filter((t) => t.startsWith("Not saved yet"))).toHaveLength(1);
});

test("a save that takes long is read out, and its end", async ({ page }) => {
  const wb = await server.createWorkbook("Slow save"), ws = await server.connect(wb);
  connected.push(ws);
  await ws.call("sheet_create", { name: "One" });
  let hold = false;
  const held: (() => void)[] = [];
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    client.onMessage((m) => srv.send(m));
    srv.onMessage((m) => { if (hold) held.push(() => client.send(m)); else client.send(m); });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(grid(page, "One")).toHaveAttribute("aria-colcount", /\d+/);
  await expect(page.locator(".status-text")).toHaveText("Saved");
  hold = true;
  await grid(page, "One").focus();
  await page.keyboard.type("5");
  await page.keyboard.press("Enter");
  const said = page.getByTestId("save-announcer");
  await expect(said).toHaveText("Your last change is still being saved");
  hold = false;
  for (const send of held.splice(0)) send();
  await expect(said).toHaveText("Saved");
});

test("while a file is added the keyboard stays on the button, and then goes to the new table", async ({ page }) => {
  await setUp(page, "Import", sheets("One"));
  let release: (() => void) | undefined;
  await page.route(/\/import/, async (route) => {
    if (route.request().method() === "POST" && !/preview/.test(route.request().url())) await new Promise<void>((ok) => { release = ok; });
    await route.continue();
  });
  const dialog = await getFile(page, { name: "people.csv", mimeType: "text/csv", buffer: Buffer.from("id,name\n1,Ada\n2,Linus\n") });
  const add = dialog.getByRole("button", { name: "Add to workbook" });
  await expect(add).toBeEnabled();
  await dialog.getByRole("textbox", { name: /name/i }).first().focus();
  await page.keyboard.press("Enter");
  await expect.poll(() => !!release).toBe(true);
  await expect(add).toBeFocused();
  await expect(add).toHaveAttribute("aria-disabled", "true");
  await expect(dialog.locator("footer .sr-only[role=status]")).toHaveText("Adding people.csv to the workbook…");
  release!();
  await expect(dialog).toHaveCount(0);
  await expect(grid(page, "people")).toBeFocused();
});

test("questions are described by what they say", async ({ page }) => {
  await setUp(page, "Questions", async (ws) => { await orders(ws); await sheets("Plain")(ws); });
  await tab(page, "orders").click();
  await menuCommand(page, "Data", "Delete table…");
  const ask = page.getByRole("alertdialog", { name: "Delete “orders”?" });
  await expect(ask).toHaveAccessibleDescription(/This removes the table and its 12 rows\..*You cannot undo this/);
  await page.keyboard.press("Escape");
  await tab(page, "Plain").click({ button: "right" });
  await page.getByRole("menuitem", { name: /^Delete/ }).click();
  await expect(page.getByRole("alertdialog")).toHaveAccessibleDescription(/removes its cells and formulas.*You can undo this/);
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete" }).click();
  await expect(tab(page, "Plain")).toHaveCount(0);
  await expect(page.locator(".grid-host")).toBeFocused();
  // As it says.
  await page.keyboard.press("ControlOrMeta+z");
  await expect(tab(page, "Plain")).toBeVisible();
});

test("a table that a formula reads is described too", async ({ page }) => {
  await setUp(page, "Held", async (ws) => {
    await orders(ws);
    const { index } = await ws.call("sheet_create", { name: "Report" });
    await ws.call("sheet_set", { sheet: index, inputs: [{ row: 0, column: 0, value: "=SUM(orders[amount])" }] });
  });
  await tab(page, "orders").click();
  await menuCommand(page, "Data", "Delete table…");
  await expect(page.getByRole("alertdialog", { name: "“orders” cannot be deleted yet" })).toHaveAccessibleDescription(/A formula reads the table orders: Report!A1/);
});

test("a table is renamed by the rules of names, each said", async ({ page }) => {
  const ws = await setUp(page, "Names", orders);
  await tab(page, "orders").click({ button: "right" });
  await page.getByRole("menuitem", { name: /^Rename/ }).first().click();
  const dialog = page.getByRole("dialog"), name = dialog.getByRole("textbox", { name: "Name" }), said = dialog.getByRole("alert");
  await expect(dialog).toContainText("Spaces and hyphens become _.");
  for (const [typed, why] of [["", "A table needs a name."], ["A1", "the address of a cell"], ["2024 sales!", "and not !"]]) {
    await name.fill(typed);
    await dialog.getByRole("button", { name: "Rename" }).click();
    await expect(said).toContainText(why);
  }
  expect((await ws.call("tables", {})).map((t: { name: string }) => t.name)).toEqual(["orders"]);
  await name.fill("sales 2024");
  await dialog.getByRole("button", { name: "Rename" }).click();
  await expect(tab(page, "sales_2024")).toBeVisible();
});

test("the grid holds only rows after an edit, and with a formula being typed", async ({ page }) => {
  await setUp(page, "Tree", sheets("One"));
  await grid(page, "One").focus();
  const inGrid = async () => (await new AxeBuilder({ page }).include(".grid-host").withRules(["aria-required-children"]).analyze()).violations;
  await page.keyboard.type("=SUM(1,2)");
  await expect(bar(page)).toHaveValue("=SUM(1,2)");
  await page.keyboard.press("Enter");
  await expect(at(page)).toHaveText("A2");
  expect(await inGrid()).toEqual([]);
  await expect(page.locator(".grid-host [role=status]")).toHaveCount(0);
});

test("an empty file offers nothing to add", async ({ page }) => {
  await setUp(page, "Empty", sheets("One"));
  const dialog = await getFile(page, { name: "empty.csv", mimeType: "text/csv", buffer: Buffer.from("") });
  await expect(dialog).toContainText("there is nothing to add");
  await expect(dialog.getByRole("button", { name: "Add to workbook" })).toBeDisabled();
});

test("a button in the list of functions is not lost when the list is drawn again under it", async ({ page }) => {
  let answer: (() => void) | undefined;
  const wb = await server.createWorkbook("Functions"), ids = new Set<number>();
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    client.onMessage((m) => { const r = JSON.parse(String(m)); if (r.op === "test_function") ids.add(r.id); srv.send(m); });
    srv.onMessage((m) => { if (ids.has(JSON.parse(String(m)).id)) answer = () => client.send(m); else client.send(m); });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("button", { name: "Custom functions", exact: true }).click();
  const panel = page.getByRole("complementary", { name: "Custom functions" });
  await panel.getByRole("button", { name: "New function" }).hover();
  await expect.poll(() => !!answer).toBe(true);
  await page.mouse.down();
  answer!();
  // The answer is told in the list, once the button is free.
  await page.waitForTimeout(200);
  await page.mouse.up();
  await expect(panel.getByRole("combobox", { name: "Language" })).toBeVisible();
});

test("the note of an old error goes when a new formula is typed", async ({ page }) => {
  await setUp(page, "Old note", sheets("One"));
  await grid(page, "One").focus();
  await page.keyboard.type("=1/0");
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowUp");
  const note = page.locator(".cell-note");
  await expect(note).toBeVisible();
  await page.keyboard.type("=1+");
  await expect(note).toBeHidden();
  await page.keyboard.press("Escape");
  await expect(note).toBeVisible();
});

test("Insert > Chart says why it cannot be used on text of a table", async ({ page }) => {
  await setUp(page, "Chart", orders);
  const item = async (cellName: string) => {
    await goToCell(page, cellName);
    await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "Insert", exact: true }).click();
    return page.getByRole("menuitem", { name: /^Chart/ });
  };
  const off = await item("B3");
  await expect(off).toHaveAttribute("aria-disabled", "true");
  await expect(off).toContainText("Choose a column of numbers");
  await page.keyboard.press("Escape");
  await expect(await item("C3")).not.toHaveAttribute("aria-disabled", "true");
});
