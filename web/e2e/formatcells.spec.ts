// The Format cells dialog, cell styles, border weight and color, gridlines and headings.

import { expect, test, type Page } from "@playwright/test";
import { Server, goToCell, menuCommand } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

async function setUp(page: Page) {
  const wb = await server.createWorkbook("Formats"), ws = await server.connect(wb);
  const sheet = (await ws.call("sheet_create", { name: "One" })).index;
  await ws.call("sheet_set", { sheet, inputs: [{ row: 0, column: 0, value: "-1234.5" }, { row: 0, column: 1, value: "Some words that are longer than their cell" }] });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".grid-host")).toBeVisible();
  await goToCell(page, "A1");
  const style = async (row: number, column: number) =>
    (await ws.call("sheet_fetch", { sheet, row_start: row, row_count: 1, column_count: column + 1 })).styles?.find((s: { row: number; column: number }) => s.row === row && s.column === column)?.style ?? {};
  return { ws, sheet, style, dialog: page.getByRole("dialog", { name: /^Format cells/ }) };
}
const pick = async (page: Page, within: ReturnType<Page["getByRole"]>, name: string, option: string) => {
  await within.getByRole("combobox", { name, exact: true }).click();
  await page.getByRole("option", { name: option, exact: true }).click();
};
const view = async (page: Page, item: string) => {
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "View", exact: true }).click();
  await page.locator(".menu").getByText(item, { exact: true }).click();
};

test("Ctrl+1 formats number, alignment, font, border and fill as one step", async ({ page }) => {
  const { ws, style, dialog } = await setUp(page);
  await page.keyboard.press("ControlOrMeta+1");
  await dialog.getByRole("radio", { name: "Currency" }).click();
  await pick(page, dialog, "Negative numbers", "(1,234.10)");
  await expect(dialog.getByRole("img", { name: "Preview: ($1,234.50)" })).toBeVisible();
  await dialog.getByRole("tab", { name: "Alignment" }).click();
  await dialog.getByRole("spinbutton", { name: "Angle" }).fill("45");
  await dialog.getByRole("tab", { name: "Font" }).click();
  await pick(page, dialog, "Font", "Georgia");
  await pick(page, dialog, "Underline", "Double");
  await dialog.getByRole("tab", { name: "Border" }).click();
  await dialog.getByRole("radio", { name: "Thick" }).click();
  await dialog.getByRole("button", { name: "Outline" }).click();
  await dialog.getByRole("button", { name: "Apply" }).click();
  await expect(dialog).toBeHidden();
  expect(await style(0, 0)).toMatchObject({ num_fmt: "$#,##0.00;($#,##0.00)", rotation: 45, font: "Georgia", u: true, uu: true, borders: "trbl", lines: { t: { style: "thick" } } });
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(() => style(0, 0)).toEqual({});
  ws.close();
});

test("a custom code is previewed, and a broken one is not applied", async ({ page }) => {
  const { ws, style, dialog } = await setUp(page);
  await page.keyboard.press("ControlOrMeta+1");
  await dialog.getByRole("radio", { name: "Custom" }).click();
  const code = dialog.getByRole("textbox", { name: "Format code" });
  await code.fill('0.0" kg"');
  await expect(dialog.getByRole("img", { name: "Preview: -1234.5 kg" })).toBeVisible();
  await code.press("Enter");
  await expect(dialog).toBeHidden();
  expect((await style(0, 0)).num_fmt).toBe('0.0" kg"');
  // The dialog starts from what the grid shows, so wait until it shows the new format.
  await expect(page.getByRole("gridcell", { name: "A1: -1234.5 kg" })).toBeVisible();
  await page.keyboard.press("ControlOrMeta+1");
  await expect(dialog.getByRole("button", { name: '0.0" kg"' })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  ws.close();
});

test("wrapped text makes its row taller in the same step", async ({ page }) => {
  const { ws, sheet, dialog } = await setUp(page);
  const heights = async () => (await ws.call("sheet_layout", { sheet })).rows ?? [];
  const before = JSON.stringify(await heights());
  await goToCell(page, "B1");
  await page.keyboard.press("ControlOrMeta+1");
  await dialog.getByRole("tab", { name: "Alignment" }).click();
  await dialog.getByRole("checkbox", { name: "Wrap text" }).check();
  await dialog.getByRole("button", { name: "Apply" }).click();
  await expect(dialog).toBeHidden();
  await expect.poll(async () => JSON.stringify(await heights())).not.toBe(before);
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => JSON.stringify(await heights())).toBe(before);
  ws.close();
});

test("cell styles are applied, saved with the workbook and deleted", async ({ page }) => {
  const { ws, style } = await setUp(page);
  const gallery = page.getByRole("dialog", { name: "Cell styles" });
  await menuCommand(page, "Format", /^Cell styles/);
  await gallery.getByRole("button", { name: "Bad", exact: true }).click();
  await expect(gallery).toBeHidden();
  expect(await style(0, 0)).toMatchObject({ b: true, u: true, fill: "#FEE2E2" });
  await menuCommand(page, "Format", /^Cell styles/);
  await gallery.getByRole("button", { name: "New style from selection…" }).click();
  await page.getByRole("textbox", { name: "Name" }).fill("Alarm");
  await page.getByRole("button", { name: "Save style" }).click();
  await expect(gallery.getByRole("button", { name: "Alarm", exact: true })).toBeVisible();
  await gallery.getByRole("button", { name: "Delete the style Alarm" }).click();
  await page.getByRole("button", { name: "Delete", exact: true }).last().click();
  await expect(gallery.getByRole("button", { name: "Alarm", exact: true })).toBeHidden();
  ws.close();
});

test("gridlines and headings are hidden for the sheet, and stay so", async ({ page }) => {
  const { ws, sheet } = await setUp(page);
  await view(page, "Gridlines");
  await expect.poll(() => ws.call("sheet_shows", { sheet })).toEqual({ gridlines: false, headings: true });
  await view(page, "Row and column headings");
  await expect.poll(() => ws.call("sheet_shows", { sheet })).toEqual({ gridlines: false, headings: false });
  await page.reload();
  await expect(page.locator(".grid-host")).toBeVisible();
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(() => ws.call("sheet_shows", { sheet })).toEqual({ gridlines: false, headings: true });
  ws.close();
});

test("a date typed into a day-first cell is read day first, and stays when it is entered again", async ({ page }) => {
  const { ws, sheet } = await setUp(page);
  await ws.call("sheet_style", { sheet, area: { row: 2, column: 0, rows: 1, columns: 1 }, style: { num_fmt: "d/m/yy" } });
  await ws.call("sheet_set", { sheet, inputs: [{ row: 2, column: 1, value: "=TEXT(A3,\"yyyy-mm-dd\")" }] });
  const cells = async () => ((await ws.call("sheet_fetch", { sheet, row_start: 2, row_count: 1, column_count: 2 })).rows[0] ?? []).map((c: [string] | null) => c?.[0]);
  await goToCell(page, "A3");
  await page.keyboard.type("4/1/27");
  await page.keyboard.press("Enter");
  await expect.poll(cells).toEqual(["4/1/27", "2027-01-04"]);
  await goToCell(page, "A3");
  await expect(page.getByRole("gridcell", { name: "A3: 4/1/27" })).toBeVisible();
  await page.keyboard.press("F2");
  await expect(page.locator(".grid-editor")).toHaveValue("4/1/27");
  // Changed and changed back, so that the text is sent.
  await page.keyboard.type("8");
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Enter");
  await goToCell(page, "A3");
  await page.keyboard.press("F2");
  await page.keyboard.press("End");
  await page.keyboard.press("Backspace");
  await page.keyboard.type("8");
  await page.keyboard.press("Enter");
  await expect.poll(cells).toEqual(["4/1/28", "2028-01-04"]);
  ws.close();
});
