// =SPARKLINE(…) draws in its own cell. The drawing is on the canvas, so the test compares the
// picture of the cell before and after, and asks the server what is drawn.

import { expect, test } from "@playwright/test";
import { Server } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("a sparkline typed as a formula is drawn, and the menu points at the formula", async ({ page }) => {
  const wb = await server.createWorkbook("Sparkline formula"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_set", { sheet: 0, inputs: [3, 9, 1, 7].map((n, i) => ({ row: 0, column: i + 1, value: String(n) })) });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^S/ }).click();
  const box = (await page.locator(".grid-scroller").boundingBox())!;
  const cell = { x: box.x + 56, y: box.y + 34, width: 60, height: 20 };
  // Look at A1 while another cell is active, so that the selection is in neither picture.
  const away = () => page.mouse.click(box.x + 90, box.y + 32 + 24 * 6 + 12);
  await away();
  const before = await page.screenshot({ clip: cell });
  await page.mouse.click(box.x + 84, box.y + 44);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.keyboard.type('=SPARKLINE(B1:E1,{"charttype","column"})');
  await page.keyboard.press("Enter");
  await expect.poll(async () => await ws.call("sheet_sparklines", { sheet: 0 })).toMatchObject([
    { row: 0, column: 0, kind: "bars", formula: true, values: [3, 9, 1, 7] },
  ]);
  await away();
  await expect.poll(async () => (await page.screenshot({ clip: cell })).equals(before)).toBe(false);

  await page.mouse.click(box.x + 84, box.y + 44);
  await page.keyboard.press("ControlOrMeta+Shift+k");
  await page.keyboard.type("Sparklines");
  await page.keyboard.press("Enter");
  await expect(page.getByText("This sparkline comes from the cell's formula.")).toBeVisible();
  ws.close();
});
