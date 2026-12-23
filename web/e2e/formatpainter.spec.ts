// The format painter: the next selection takes the format, in one step; a double click keeps it
// on until Escape; a Table's column takes the number format only.

import { expect, test, type Page } from "@playwright/test";
import { Server, goToCell } from "./server";

const server = new Server();
// A workbook with a connection stays open, and this server has room for two: close each one.
let open: { close(): void } | null = null;
test.afterEach(() => { open?.close(); open = null; });
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

const go = async (page: Page, ref: string) => {
  await goToCell(page, ref);
  await expect(page.locator(".cell-ref")).toHaveText(ref);
};

async function setUp(page: Page) {
  const wb = await server.createWorkbook("Painter"), ws = await server.connect(wb);
  open = ws;
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_paste_cells", { sheet: 0, row: 0, column: 0, mode: "all", cells: [
    [{ value: "Total", style: { b: true, fill: "#D5EFE4" } }, { value: "12.5", style: { num_fmt: "$#,##0.00" } }], [{ value: "a" }, { value: "2" }]] });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^S/ }).click();
  const style = async (row: number, column: number) => {
    const block = await ws.call("sheet_fetch", { sheet: 0, row_start: row, row_count: 1, column_start: column, column_count: 1 });
    return (block.styles ?? []).find((s: any) => s.row === row && s.column === column)?.style ?? null;
  };
  return { ws, style, button: page.getByRole("button", { name: "Format painter", exact: true }) };
}

test("one press paints the next selection, as one step", async ({ page }) => {
  const { style, button } = await setUp(page);
  await go(page, "A1:B1");
  await button.click();
  await expect(button).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".paint-hint")).toContainText("Select cells to paint");
  await go(page, "D4");
  await page.keyboard.press("Enter");
  await expect(button).toHaveAttribute("aria-pressed", "false");
  // One cell stands for as many as were copied.
  await expect.poll(() => style(3, 3)).toMatchObject({ b: true, fill: "#D5EFE4" });
  expect(await style(3, 4)).toMatchObject({ num_fmt: "$#,##0.00" });
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(() => style(3, 3)).toBeNull();
  expect(await style(3, 4)).toBeNull();
});

test("a double press stays on, repeats over a larger selection, and Escape ends it", async ({ page }) => {
  const { style, button } = await setUp(page);
  await go(page, "A1:B1");
  await button.dblclick();
  await expect(page.locator(".paint-hint")).toContainText("Stays on until Esc");
  await go(page, "D1:G3");
  await page.keyboard.press("Enter");
  await expect.poll(() => style(2, 5)).toMatchObject({ b: true });
  expect(await style(2, 6)).toMatchObject({ num_fmt: "$#,##0.00" });
  await expect(button).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("Escape");
  await expect(button).toHaveAttribute("aria-pressed", "false");
  await expect(page.locator(".paint-hint")).toBeHidden();
});
