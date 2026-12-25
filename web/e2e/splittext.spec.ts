// Split text to columns: which cells it takes for a heading.

import { expect, test } from "@playwright/test";
import { Server, goToCell, menuCommand } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("the first name of a list is taken for a heading only when the selection starts at the top of it", async ({ page }) => {
  const wb = await server.createWorkbook("Split"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "People" });
  await ws.call("sheet_set", { sheet: 0, inputs: ["name", "Amara Okafor", "Finn Larsen", "Elif Kaya"].map((value, row) => ({ row, column: 0, value })) });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /People/ }).click();
  const heading = page.getByRole("checkbox", { name: "First row has column names" });
  await goToCell(page, "A2:A4");
  await menuCommand(page, "Data", /^Split text/);
  await expect(heading).not.toBeChecked();
  await page.keyboard.press("Escape");
  await expect(heading).toHaveCount(0);
  await goToCell(page, "A1:A4");
  await menuCommand(page, "Data", /^Split text/);
  await expect(heading).toBeChecked();
  ws.close();
});
