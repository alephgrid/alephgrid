// The shell the dialogs share: the title is the name, the buttons and the error are always in
// view, an error stands at its field, the focus is never lost, and cells can be picked on the sheet.
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { Server, choose, goToCell, menuCommand, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
test.use({ viewport: { width: 1280, height: 800 } });
let connected: WsClient | null = null;
test.afterEach(() => { connected?.close(); connected = null; });

const ROWS = [["Region", "Q1", "Q2"], ["North", "10", "20"], ["South", "30", "40"], ["Total", "=B2+B3", "=C2+C3"]];

async function open(page: Page, name: string, rows = ROWS): Promise<WsClient> {
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  const wb = await server.createWorkbook(name), ws = connected = await server.connect(wb);
  await ws.call("sheet_create", { name: "Plan" });
  await ws.call("sheet_set", { sheet: 0, inputs: rows.flatMap((r, i) => r.map((value, j) => ({ row: i, column: j, value }))) });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("tab", { name: "Plan" })).toBeVisible();
  await goToCell(page, "A1");
  return ws;
}

async function whatIf(page: Page, item: string): Promise<Locator> {
  await menuCommand(page, "Data", /^What-if analysis/);
  await page.getByRole("menu", { name: "What-if analysis" }).getByRole("menuitem", { name: item }).click();
  return page.getByRole("dialog");
}

/** The field has the error, the only one shown, and loses it with the next change. */
async function faultAt(scope: Locator, field: Locator, message: RegExp, fix: () => Promise<unknown>): Promise<void> {
  await expect(field).toHaveAttribute("aria-invalid", "true");
  await expect(field).toHaveAccessibleDescription(message);
  await expect(scope.locator('[aria-invalid="true"]')).toHaveCount(1);
  await expect(scope.getByRole("alert").filter({ hasText: /\S/ })).toHaveCount(1);
  await fix();
  await expect(scope.locator('[aria-invalid="true"]')).toHaveCount(0);
  await expect(scope.getByRole("alert").filter({ hasText: /\S/ })).toHaveCount(0);
}

// All of it, but for a part of a pixel at an edge.
const inView = async (x: Locator) => expect(x).toBeInViewport({ ratio: 0.98 });

test("a refused form keeps the focus on its button, marks its field and says it once", async ({ page }) => {
  await open(page, "Faults");
  const d = await whatIf(page, "Data table…"), table = d.getByLabel("Range"), row = d.getByLabel("Row input cell");
  await table.fill("nothing");
  await d.getByRole("button", { name: /Fill the table|Save/ }).click();
  await faultAt(d, table, /Write cells, as in/, () => table.fill("A1:C4"));
  await row.fill("A1:A2");
  await d.getByRole("button", { name: "Fill the table" }).click();
  await faultAt(d, row, /Write one cell/, () => row.fill(""));
  // Refused by the server: the button is still where the focus is.
  await row.fill("A1");
  await d.getByRole("button", { name: "Fill the table" }).focus();
  await page.keyboard.press("Enter");
  await expect(d.getByRole("alert").filter({ hasText: /\S/ })).toHaveCount(1);
  await expect(d.getByRole("button", { name: "Fill the table" })).toBeFocused();
});

test("the tools of the Data menu tie each error to its field", async ({ page }) => {
  await open(page, "Data faults");
  let d = await whatIf(page, "Solver…");
  const by = d.getByLabel("By changing cells");
  await by.fill("?");
  await d.getByRole("button", { name: "Solve" }).click();
  await faultAt(d, by, /Write cells/, () => by.fill("B2"));
  await page.keyboard.press("Escape");
  d = await whatIf(page, "Forecast sheet…");
  await d.getByLabel("Dates").fill("A1:A4");
  await d.getByLabel("Values").fill("?");
  await d.getByRole("button", { name: "Create sheet" }).click();
  await faultAt(d, d.getByLabel("Values"), /Write cells/, () => d.getByLabel("Values").fill("B1:B4"));
  await page.keyboard.press("Escape");
  await menuCommand(page, "Data", /^Goal seek/);
  d = page.getByRole("dialog", { name: "Goal seek" });
  await d.getByLabel("To this result").fill("much");
  await d.getByRole("button", { name: "Find" }).click();
  await faultAt(d, d.getByLabel("To this result"), /as a number/, () => d.getByLabel("To this result").fill("5"));
});

test("a pivot table without room says so at its first cell, a link at its address", async ({ page }) => {
  await open(page, "Pivot and link");
  await goToCell(page, "A1");
  await menuCommand(page, "Insert", /^Pivot table…/);
  let d = page.getByRole("dialog", { name: "Insert pivot table" });
  await choose(d.getByRole("combobox", { name: "Place pivot table in" }), "Plan");
  const cell = d.getByRole("textbox", { name: "Place result in" });
  await cell.fill("A1");
  await d.getByRole("button", { name: "Insert", exact: true }).click();
  await faultAt(d, cell, /\S/, () => cell.fill("H1"));
  await page.keyboard.press("Escape");
  await goToCell(page, "E1");
  await menuCommand(page, "Insert", /^Link…/);
  d = page.getByRole("dialog", { name: /^Link/ });
  const web = d.getByRole("textbox", { name: "Web address" });
  await web.fill("ftp://x");
  await d.getByRole("button", { name: "Add link" }).click();
  await faultAt(d, web, /Start the web address with https/, () => choose(d.getByRole("combobox", { name: "Link to" }), "An email address"));
});

test("a broken formula is tied to the formula bar until it changes", async ({ page }) => {
  await open(page, "Broken formula");
  await goToCell(page, "F1");
  const bar = page.getByRole("combobox", { name: "Cell value or formula" });
  await bar.click();
  await bar.fill("=SUM(B1");
  await bar.fill("=SUM(B1:)+");
  await page.keyboard.press("Enter");
  await expect(bar).toHaveAttribute("aria-invalid", "true");
  await expect(bar).toHaveAccessibleDescription(/Formula not saved/);
  await bar.press("End");
  await page.keyboard.type("1");
  await expect(bar).not.toHaveAttribute("aria-invalid", "true");
  await expect(page.getByText(/Formula not saved/)).toBeHidden();
});

test("the buttons and the error of long forms are in view at 1280x800", async ({ page }) => {
  await open(page, "Long forms");
  await menuCommand(page, "Sheet", /^Protect sheet…/);
  const d = page.getByRole("dialog", { name: /^Protect/ });
  await inView(d.getByRole("button", { name: "Protect sheet" }));
  // The password stands in a part that opens; a fault in it opens that part again.
  const fold = d.locator("summary").filter({ hasText: "Password" });
  await fold.click();
  await inView(d.getByRole("button", { name: "Protect sheet" }));
  await d.getByLabel("Password", { exact: true }).fill("one");
  await d.getByLabel("Password again").fill("two");
  await fold.click();
  await expect(d.getByLabel("Password again")).toBeHidden();
  await d.getByRole("button", { name: "Protect sheet" }).click();
  await inView(d.getByText("The passwords do not match."));
  // The error takes no room from its field.
  expect((await d.getByLabel("Password again").boundingBox())!.height).toBeGreaterThan(20);
  await inView(d.getByRole("button", { name: "Protect sheet" }));
  await faultAt(d, d.getByLabel("Password again"), /do not match/, () => d.getByLabel("Password again").fill("one"));
  await page.keyboard.press("Escape");
  await goToCell(page, "D2");
  await menuCommand(page, "Data", /^Data validation/);
  const panel = page.locator('[data-panel="rules"]');
  await inView(panel.getByRole("button", { name: "Add rule" }));
  await panel.getByRole("button", { name: "Add rule" }).click();
  await inView(panel.getByText("Enter at least one value under Values."));
  await faultAt(panel, panel.getByLabel("Values", { exact: true }), /at least one value/, () => panel.getByLabel("Values", { exact: true }).fill("Yes\nNo"));
  // The new rule in the list has the focus.
  await panel.getByRole("button", { name: "Add rule" }).click();
  await expect(panel.locator(".side-rules .side-rule")).toBeFocused();
  await inView(panel.locator(".side-rules .side-rule"));
});

test("Escape closes the colors, not the dialog under them, after a click too", async ({ page }) => {
  await open(page, "Colors");
  await page.keyboard.press("ControlOrMeta+1");
  const d = page.getByRole("dialog", { name: /^Format cells/ });
  await d.getByRole("tab", { name: "Font" }).click();
  await d.getByRole("button", { name: /^Color:/ }).click();
  const colors = page.getByRole("dialog", { name: "Color", exact: true });
  await expect(colors).toBeVisible();
  // The dialog under it used to take the focus back a moment after the click.
  await page.waitForTimeout(100);
  await page.keyboard.press("Escape");
  await expect(colors).toHaveCount(0);
  await expect(d).toBeVisible();
  await expect(d.getByRole("button", { name: /^Color:/ })).toBeFocused();
  // A list too, and it is tied to its button while open.
  const list = d.getByRole("combobox", { name: "Underline" });
  await list.click();
  await expect(page.locator(`#${await list.getAttribute("aria-controls")}`)).toHaveRole("listbox");
  await page.keyboard.press("Escape");
  await expect(d).toBeVisible();
});

test("a format code that cannot be read is said once, at the code", async ({ page }) => {
  await open(page, "Codes");
  await page.keyboard.press("ControlOrMeta+1");
  const d = page.getByRole("dialog", { name: /^Format cells/ });
  await d.getByRole("radio", { name: "Custom" }).click();
  const code = d.getByRole("textbox", { name: "Format code" });
  await code.fill('0"');
  await expect(d.getByText("This format code is not complete. Check its quotes and brackets.")).toBeVisible();
  await d.getByRole("tab", { name: "Font" }).click();
  await d.getByRole("button", { name: "Apply" }).click();
  await expect(d.getByText("This format code is not complete. Check its quotes and brackets.")).toHaveCount(1);
  await expect(code).toHaveAccessibleDescription(/not complete/);
  await code.fill("0.0");
  await expect(d.getByText("This format code is not complete. Check its quotes and brackets.")).toHaveCount(0);
  await expect(d.getByRole("alert").filter({ hasText: /\S/ })).toHaveCount(0);
});

test("the scenarios dialog has the name of what it shows, and the focus when a row goes", async ({ page }) => {
  const ws = await open(page, "Scenario names");
  for (const name of ["Good", "Bad"]) await ws.call("sheet_scenario_set", { sheet: 0, scenario: { name, note: "", cells: [{ row: 1, column: 1, value: "1" }] } });
  await whatIf(page, "Scenarios…");
  const d = page.getByRole("dialog", { name: "Scenarios", exact: true });
  await expect(d).toBeVisible();
  await d.getByRole("button", { name: "Delete Good" }).click();
  await expect(d.getByRole("button", { name: "Delete Good" })).toHaveCount(0);
  await expect.poll(() => d.evaluate((x) => x.contains(document.activeElement) && document.activeElement !== x)).toBe(true);
  await d.getByRole("button", { name: "Add scenario…" }).click();
  await expect(page.getByRole("dialog", { name: "Add scenario" })).toBeVisible();
  await page.getByRole("button", { name: "Back" }).click();
  await expect(d).toBeVisible();
});

test("a field of cells is picked on the sheet, with the pointer and with the keys", async ({ page }) => {
  await open(page, "Pick");
  let d = await whatIf(page, "Data table…");
  const table = d.getByLabel("Range");
  await table.fill("A1");
  await table.locator("..").getByRole("button", { name: "Pick on the sheet" }).click();
  const bar = page.getByRole("dialog", { name: "Pick cells for Range" });
  await expect(bar).toBeVisible();
  await expect(table).toBeHidden();
  // A sheet's cells, by their places on the grid.
  const grid = (await page.locator(".grid-host").boundingBox())!;
  await page.mouse.move(grid.x + 250, grid.y + 40);
  await page.mouse.down();
  await page.mouse.move(grid.x + 370, grid.y + 110, { steps: 5 });
  await page.mouse.up();
  await expect(bar.locator("output")).toHaveText(/^[A-Z]\d+:[A-Z]\d+$/);
  const picked = (await bar.locator("output").textContent())!;
  expect(await new AxeBuilder({ page }).include(".pick-bar").analyze().then((r) => r.violations.map((v) => v.id))).toEqual([]);
  await page.keyboard.press("Enter");
  await expect(bar).toHaveCount(0);
  await expect(table).toHaveValue(picked);
  await expect(table).toBeFocused();
  // The keys, for one cell; Escape goes back and changes nothing.
  const row = d.getByLabel("Row input cell"), pick = row.locator("..").getByRole("button", { name: "Pick on the sheet" });
  await row.fill("B2");
  await pick.focus();
  await page.keyboard.press("Enter");
  await expect(page.locator(".pick-bar output")).toHaveText("B2");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Shift+ArrowRight");
  await expect(page.locator(".pick-bar output")).toHaveText("C3");
  await page.keyboard.press("Escape");
  await expect(row).toHaveValue("B2");
  await expect(d).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(d).toHaveCount(0);
  // Several ranges: the one picked joins those before it.
  d = await whatIf(page, "Solver…");
  const by = d.getByLabel("By changing cells");
  await by.fill("B2, C2");
  await by.locator("..").getByRole("button", { name: "Pick on the sheet" }).click();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(by).toHaveValue("B2, C3");
});

test("a rule of the kind that informs says so and keeps the value", async ({ page }) => {
  const ws = await open(page, "Informs");
  await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [], validations: [{ area: { row: 0, column: 4, rows: 1, columns: 1 }, kind: "whole", min: 1, max: 5, warn: true, alert: "information", title: "Out of range", message: "Usually 1 to 5" }] } });
  await page.reload();
  await goToCell(page, "E1");
  await page.keyboard.type("9");
  await page.keyboard.press("Enter");
  await expect(page.locator(".toast")).toContainText("Usually 1 to 5");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
  await expect.poll(async () => (await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 1, column_count: 5 })).rows[0]?.[4]?.[0]).toBe("9");
});

test("shapes are objects to work with, not pictures; Formula help is one Tab stop", async ({ page }) => {
  await open(page, "Objects");
  await menuCommand(page, "Insert", /^Rectangle$/);
  const shape = page.locator(".sheet-shape");
  await expect(shape).toHaveRole("group");
  await expect(shape).toHaveAttribute("aria-roledescription", "shape");
  await expect(shape.getByRole("img")).toHaveCount(1);
  await page.keyboard.press("Enter");
  await expect(page.getByLabel("Text of the shape")).toBeFocused();
  const axe = await new AxeBuilder({ page }).include(".sheet-shapes").analyze();
  expect(axe.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id)).toEqual([]);
  await page.keyboard.press("Escape");
  await menuCommand(page, "Help", /^Function help/);
  const help = page.getByRole("dialog", { name: "Function help" }), items = help.locator(".catalog-item");
  await expect(items.nth(20)).toBeAttached();
  await expect(help.locator('.catalog-item[tabindex="0"]')).toHaveCount(1);
  await items.first().focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(items.nth(2)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(help.getByRole("heading", { level: 3 }).first()).toHaveText((await items.nth(2).textContent())!);
  await page.keyboard.press("End");
  await expect(items.last()).toBeFocused();
  await expect(help.locator('.catalog-item[tabindex="0"]')).toHaveCount(1);
});

test("saving a print setup and leaving the page-break preview keep the focus", async ({ page }) => {
  await open(page, "Print focus");
  await page.keyboard.press("ControlOrMeta+p");
  const d = page.getByRole("dialog", { name: "Print" });
  await expect(d.locator(".print-leaf").first()).toBeVisible();
  await choose(d.getByRole("combobox", { name: "Paper size" }).or(d.getByRole("combobox", { name: /Paper/ })).first(), /^A3/);
  await d.getByRole("button", { name: "Save page setup" }).click();
  await expect(page.locator(".toast")).toContainText("Page setup saved");
  await expect.poll(() => d.evaluate((x) => x.contains(document.activeElement) && document.activeElement?.tagName)).toBe("BUTTON");
  await page.keyboard.press("Escape");
  await menuCommand(page, "View", /^Page.break preview/);
  await page.locator(".page-breaks-legend").getByRole("button", { name: /^(Done|Close)$/ }).click();
  await expect(page.locator(".grid-host")).toBeFocused();
});
