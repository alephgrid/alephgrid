// What Insert puts on a sheet and in its cells: shapes, symbols, checkboxes, lists drawn as
// chips, links; and rules that ask, tell and show what is wrong.
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { Server, menuCommand, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
// An open connection keeps its workbook open, and the server holds two at a time.
let open: WsClient | null = null;
test.afterEach(() => { open?.close(); open = null; });

async function book(page: Page, name: string, inputs: { row: number; column: number; value: string }[] = []) {
  const wb = await server.createWorkbook(name), ws = open = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  if (inputs.length) await ws.call("sheet_set", { sheet: 0, inputs });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  const cell = async (r: number, c: number) => (await ws.call("sheet_fetch", { sheet: 0, row_start: r, row_count: 1, column_count: c + 1 })).rows[0]?.[c]?.[0] ?? "";
  return { ws, cell, shapes: () => ws.call("sheet_shapes", { sheet: 0 }) };
}

async function shape(page: Page, name: string) {
  await menuCommand(page, "Insert", new RegExp(`^${name}$`));
}

test("a shape is drawn, written in, moved, sized, turned, copied, ordered and deleted", async ({ page }) => {
  const { shapes } = await book(page, "Shapes");
  await shape(page, "Rectangle");
  const first = page.locator(".sheet-shape");
  await expect(first).toBeFocused();
  await page.keyboard.press("Enter");
  await page.getByLabel("Text of the shape").fill("Check these");
  await page.keyboard.press("Escape");
  await expect.poll(async () => (await shapes())[0]?.text).toBe("Check these");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Alt+ArrowRight");
  await expect.poll(async () => { const [s] = await shapes(); return [s.dx, s.height, s.turn]; }).toEqual([8, 88, 15]);
  const box = (await first.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2 + 200, box.y + box.height / 2 + 90, { steps: 4 });
  await page.mouse.up();
  await expect.poll(async () => { const [s] = await shapes(); return s.row > 0 && s.column > 0; }).toBe(true);
  await page.keyboard.press("ControlOrMeta+d");
  await expect(first).toHaveCount(2);
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("ControlOrMeta+g");
  await expect.poll(async () => { const s = await shapes(); return !!s[0].group && s[0].group === s[1].group; }).toBe(true);
  const axe = await new AxeBuilder({ page }).include(".sheet-shapes").analyze();
  expect(axe.violations.filter((v) => v.impact === "serious" || v.impact === "critical")).toEqual([]);
  await page.keyboard.press("Delete");
  await expect(first).toHaveCount(0);
  await expect(page.locator(".grid-host")).toBeFocused();
  await page.keyboard.press("ControlOrMeta+z");
  await expect(first).toHaveCount(2);
});

test("symbols go into a cell, and checkboxes toggle and are read by formulas", async ({ page }) => {
  const { cell } = await book(page, "Symbols and checkboxes", [{ row: 0, column: 0, value: "10" }, { row: 0, column: 3, value: "=COUNTIF(B1:B3,TRUE)" }]);
  await menuCommand(page, "Insert", /^Symbol/);
  const dialog = page.getByRole("dialog", { name: "Symbols" });
  await dialog.getByRole("button", { name: "Euro", exact: true }).click();
  await dialog.getByRole("button", { name: "Insert" }).click();
  await expect.poll(() => cell(0, 0)).toMatch(/€/);
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Shift+ArrowDown"); await page.keyboard.press("Shift+ArrowDown");
  await menuCommand(page, "Insert", "Checkbox");
  await expect.poll(() => cell(2, 1)).toBe("FALSE");
  // The grid shows them: before that, Space would start an edit.
  await expect(page.getByText("Checkboxes added")).toBeVisible();
  await page.keyboard.press("ArrowLeft"); await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Space");
  await expect.poll(() => cell(0, 3)).toBe("1");
});

test("a rule asks before it keeps a value, says what to enter, and circles what is wrong", async ({ page }) => {
  const { ws, cell } = await book(page, "Rules that talk", [{ row: 2, column: 0, value: "500" }]);
  await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [], validations: [
    { area: { row: 0, column: 0, rows: 5, columns: 1 }, kind: "custom", formula: "=A1<100", warn: true, alert: "warning", title: "A large amount", message: "Amounts are under 100", prompt: "An amount under 100", prompt_title: "Amount" },
    { area: { row: 0, column: 1, rows: 5, columns: 1 }, kind: "list", list: ["red", "green"], chips: true, several: true },
  ] } });
  await page.reload();
  await page.locator(".grid-host").focus();
  await expect(page.locator(".cell-card[role=status]")).toContainText("An amount under 100");
  await page.keyboard.type("250"); await page.keyboard.press("Enter");
  const ask = page.getByRole("alertdialog", { name: "A large amount" });
  await ask.getByRole("button", { name: "Cancel" }).click();
  expect(await cell(0, 0)).toBe("");
  await page.keyboard.type("250"); await page.keyboard.press("Enter");
  await ask.getByRole("button", { name: "Keep the value" }).click();
  await expect.poll(() => cell(0, 0)).toBe("250");
  await menuCommand(page, "Data", "Circle values that are not allowed");
  await expect(page.getByText("2 values break a rule.")).toBeVisible();
  // Several values of a list.
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home"); await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Alt+ArrowDown");
  const pick = page.getByRole("dialog", { name: "Values for B1" });
  await pick.getByLabel("red").check(); await pick.getByLabel("green").check();
  await pick.getByRole("button", { name: "Done" }).click();
  await expect.poll(() => cell(0, 1)).toBe("red, green");
});

test("a link goes to a place in the workbook, and only to web and email addresses outside it", async ({ page }) => {
  const { ws } = await book(page, "Links");
  await menuCommand(page, "Insert", /^Link…/);
  const dialog = page.getByRole("dialog", { name: "Link A1" });
  await dialog.getByLabel("Web address").fill("javascript:alert(1)");
  await dialog.getByRole("button", { name: "Add link" }).click();
  await expect(dialog.getByRole("alert")).toContainText("https://");
  await dialog.getByRole("combobox", { name: "Link to" }).click();
  await page.getByRole("option", { name: "A place in this workbook" }).click();
  await dialog.getByLabel("Cell", { exact: true }).fill("C5");
  await dialog.getByRole("button", { name: "Add link" }).click();
  await expect.poll(async () => (await ws.call("sheet_links", { sheet: 0 }))[0]?.target).toBe("#Data!C5");
  await expect(page.locator(".cell-card-link")).toHaveText("Data, cell C5");
  await page.locator(".cell-card[role=status]").getByRole("button", { name: "Go to cell" }).click();
  await expect(page.locator(".cell-ref")).toHaveText("C5");
});
