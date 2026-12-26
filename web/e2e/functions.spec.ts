import { expect, test } from "@playwright/test";
import { openFunctions, pick, Server } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("write, try, save, complete, call, change, go back and reopen a formula function", async ({ page }) => {
  const wb = await server.createWorkbook("Function journey");
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".status-dot.status-open")).toBeVisible();
  const panel = await openFunctions(page);
  await panel.getByRole("button", { name: "New function" }).click();
  // Nothing filled in: each field says what it needs, and the first one has the focus.
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel).toContainText("Give the function a name.");
  await expect(panel).toContainText("Name at least one argument.");
  await expect(panel).toContainText("Write the calculation.");
  await expect(panel.getByLabel("Name", { exact: true })).toBeFocused();
  await panel.getByLabel("Name", { exact: true }).fill("margin");
  await panel.getByLabel("Arguments", { exact: true }).fill("revenue, cost");
  await panel.getByLabel("Description").fill("Profit as a fraction of revenue.");
  await panel.getByLabel("Calculation").fill("(revenue-cost)/revenue");
  await panel.getByLabel("Try with revenue").fill("100");
  await panel.getByLabel("Try with cost").fill("60");
  await panel.getByRole("button", { name: "Run", exact: true }).click();
  await expect(panel.locator(".fn-try-out output")).toHaveText("0.4");
  await panel.getByRole("button", { name: "Keep as a test" }).click();
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel.getByRole("heading", { name: "MARGIN" })).toBeVisible();
  await expect(panel.locator(".fn-state")).toHaveText("Saved");
  await panel.getByRole("button", { name: "Close custom functions" }).click();
  await expect(panel).toHaveCount(0);

  await page.getByRole("tab", { name: /Sheet1/ }).click();
  const editor = page.getByRole("combobox", { name: "Cell value or formula", exact: true });
  await editor.fill("=MAR");
  const help = page.getByRole("region", { name: "Function suggestions" });
  await expect(help).toContainText("MARGIN(revenue, cost)");
  await editor.press("Tab");
  await expect(editor).toHaveValue("=MARGIN(");
  await expect(help).toContainText("Profit as a fraction of revenue");
  await expect(help).toContainText("Example: =MARGIN(100, 60) → 0.4");
  await editor.fill("=MARGIN(100,60)");
  await editor.press("Enter");
  const ws = await server.connect(wb);
  const cell = async () => (await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 1, column_count: 1 })).rows[0]?.[0]?.[0];
  await expect.poll(cell).toBe("0.4");

  // The panel comes back to the function. A failing test keeps a change from being saved.
  await openFunctions(page);
  await panel.getByLabel("Calculation").fill("revenue-cost");
  await expect(panel.locator(".fn-state")).toHaveText("Changes not saved");
  await expect(panel).toContainText("Saving recalculates 1 cell.");
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel).toContainText("Not saved: a test fails.");
  await expect(panel.locator(".fn-tests tr.fail .fn-actual")).toContainText("40");
  expect(await cell()).toBe("0.4");
  await panel.getByRole("textbox", { name: "Test 1 expected" }).fill("40");
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  // Saving puts the new version in use.
  await expect.poll(cell).toBe("40");

  await panel.getByRole("tab", { name: /Versions/ }).click();
  await panel.getByRole("button", { name: "Use version 1", exact: true }).click();
  const impact = panel.getByRole("group", { name: "Use MARGIN version 1" });
  await expect(impact).toContainText("Recalculates 1 cell: Sheet1!A1");
  expect(await cell()).toBe("40");
  await impact.getByRole("button", { name: "Use version 1", exact: true }).click();
  await expect.poll(cell).toBe("0.4");
  ws.close();
  await page.reload();
  await openFunctions(page);
  await expect(panel.locator('.fn-item[data-name="MARGIN"]')).toContainText("Used in 1 cell");
});

test("the SQL example runs, is saved and works as a Table column and in a query", async ({ page }) => {
  const wb = await server.createWorkbook("SQL functions");
  const ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "prices", sql: "SELECT 80 AS net, 0.25 AS rate" });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".status-dot.status-open")).toBeVisible();
  await page.getByRole("tab", { name: /prices/ }).click();
  const panel = await openFunctions(page);
  await panel.getByRole("button", { name: "Add WITH_TAX" }).click();
  await panel.getByRole("button", { name: "Run", exact: true }).click();
  await expect(panel.locator(".fn-try-out output")).toHaveText(/^100(\.0)?$/);
  // The server's own words for what SQL may not do.
  const body = panel.getByLabel("Calculation"), good = await body.inputValue();
  await body.fill("current_setting('threads')");
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel.locator(".fn-problem-line").filter({ hasText: "not available" })).toBeVisible();
  await expect(body).toHaveAttribute("aria-invalid", "true");
  await body.fill(good);
  const column = panel.getByRole("button", { name: "Add as a column…" });
  await expect(column).toBeDisabled();
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel.locator(".fn-state")).toHaveText("Saved");
  await column.click();
  const dialog = page.getByRole("dialog", { name: "Add column to prices" });
  await expect(dialog.getByLabel(/^Formula/)).toHaveValue("=WITH_TAX([net], [rate])");
  await dialog.getByLabel("Name").fill("gross");
  await dialog.getByRole("button", { name: "Add column" }).click();
  await expect(dialog).toHaveCount(0);
  expect((await ws.call("query", { sql: "SELECT gross, WITH_TAX(100, 0.2) FROM prices" })).rows).toEqual([[100, 120]]);
  ws.close();
});

test("SQL-disabled server permits formula publication and pins but refuses SQL functions", async () => {
  const restricted = new Server(["--disable-sql"]);
  await restricted.start();
  try {
    const wb = await restricted.createWorkbook("Formula only");
    const ws = await restricted.connect(wb);
    const definition = { name: "ADDONE", kind: "formula", arguments: ["value"], source: "value+1", documentation: "", tests: [] };
    await ws.call("publish_function", { definition });
    await ws.call("pin_functions", { pins: { ADDONE: 1 } });
    await expect(ws.call("publish_function", { definition: { ...definition, name: "SQLFUNC", kind: "sql" } })).rejects.toThrow(/disabled/);
    ws.close();
  } finally { await restricted.dispose(); }
});

test("custom functions open from the menu, command search and formula help", async ({ page }) => {
  const wb = await server.createWorkbook("Ways in");
  const ws = await server.connect(wb);
  await ws.call("publish_function", { definition: { name: "HALF", kind: "formula", arguments: ["x"], source: "x/2", documentation: "Half of x.", tests: [] } });
  ws.close();
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".status-dot.status-open")).toBeVisible();
  const panel = page.getByRole("complementary", { name: "Custom functions" });
  await page.keyboard.press("ControlOrMeta+Shift+k");
  await page.keyboard.type("Custom functions");
  await page.keyboard.press("Enter");
  await expect(panel).toBeVisible();
  await panel.getByRole("button", { name: "Close custom functions" }).click();
  await page.getByRole("tab", { name: /Sheet1/ }).click();
  await page.keyboard.press("Shift+F3");
  const help = page.getByRole("dialog", { name: "Function help" }).or(page.locator(".catalog-dialog"));
  await expect(help.getByRole("button", { name: /^HALF/ })).toBeVisible();
  await expect(help).toContainText("HALF(x)");
  await expect(help).toContainText("Half of x.");
  await help.getByRole("button", { name: "Open function" }).click();
  await expect(panel.getByRole("heading", { name: "HALF" })).toBeVisible();
  await panel.getByRole("button", { name: "Function options" }).click();
  await page.getByRole("menuitem", { name: /^Delete/ }).click();
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(page.getByText("Deleted HALF")).toBeVisible();
});

test("a server without Python says so where Python is offered", async ({ page }) => {
  const wb = await server.createWorkbook("No Python");
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".status-dot.status-open")).toBeVisible();
  const panel = await openFunctions(page);
  await expect(panel.getByRole("button", { name: "Add CLEAN_CODE" })).toBeDisabled();
  await expect(panel).toContainText("Python is not set up on this server.");
  await panel.getByRole("button", { name: "New function" }).click();
  await pick(panel, "Language", "Python");
  await expect(panel.getByRole("note")).toContainText("--python-runtime");
  await expect(panel.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
});
