// 2.01, 2.02, 2.04 and the 2.10 gate: sheets through the UI, live updates between two
// people, undo/redo with recalculation and reopen, and a new user's first session.

import { expect, test, type Page } from "@playwright/test";
import { Server, getFile } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

/** Wait until a sheet is open and ready for keyboard input. */
async function sheetReady(page: Page): Promise<void> {
  await expect(page.getByRole("grid", { name: /^Sheet / })).toHaveAttribute("aria-colcount", /\d+/);
  await expect(page.locator(".cell-ref")).not.toHaveText("");
}

async function type(page: Page, cell: [number, number], text: string): Promise<void> {
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < cell[0]; i++) await page.keyboard.press("ArrowDown");
  for (let i = 0; i < cell[1]; i++) await page.keyboard.press("ArrowRight");
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
}

/** The displayed value of a cell, as exposed to assistive technology. */
async function shown(page: Page, cell: [number, number]): Promise<string> {
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < cell[0]; i++) await page.keyboard.press("ArrowDown");
  for (let i = 0; i < cell[1]; i++) await page.keyboard.press("ArrowRight");
  const id = await page.locator(".grid-host").getAttribute("aria-activedescendant");
  const activeCell = page.locator(`#${id}`);
  // Keyboard selection is synchronous, but the accessible cell updates on the
  // next animation frame. Wait for its coordinates before reading its value;
  // otherwise polling navigates again before the previous selection is painted.
  try {
    await expect(activeCell.locator("..")).toHaveAttribute("aria-rowindex", String(cell[0] + 2), { timeout: 500 });
    await expect(activeCell).toHaveAttribute("aria-colindex", String(cell[1] + 1), { timeout: 500 });
  } catch {
    // Opening a view can reset selection during navigation. Let the outer
    // value assertion retry navigation once the view has settled.
    return "selection pending";
  }
  return (await activeCell.getAttribute("aria-label")) ?? "";
}

test("blank sheet in a new workbook, edits, errors, and live updates for a second person", async ({ page, browser }) => {
  await page.goto(server.url);
  await page.getByRole("button", { name: /New (blank )?workbook/ }).first().click();
  await page.getByRole("dialog", { name: "New workbook" }).getByRole("button", { name: "Create" }).click();
  // U.03b: straight into a blank sheet, with A1 ready for typing.
  await expect(page.getByRole("tab", { name: /Sheet/ })).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".grid-host")).toBeFocused();
  // U.05: SQL stays closed until asked for.
  await expect(page.getByRole("region", { name: /SQL/ })).toHaveCount(0);
  // Ordinary cells: no Table is offered.
  await expect(page.getByRole("button", { name: /^Table / })).toHaveCount(0);
  await sheetReady(page);

  await type(page, [0, 0], "10");
  await type(page, [1, 0], "0");
  await type(page, [2, 0], "=A1/A2");
  await type(page, [3, 0], "=A1*2");
  await expect.poll(() => shown(page, [2, 0])).toBe("A3: #DIV/0!, formula");
  await expect.poll(() => shown(page, [3, 0])).toBe("A4: 20, formula");

  // A second person sees changes without reloading.
  const other = await browser.newPage();
  await other.goto(page.url());
  await other.getByRole("tab", { name: /Sheet/ }).click();
  await expect.poll(() => shown(other, [3, 0])).toBe("A4: 20, formula");
  await type(page, [0, 0], "21");
  await expect.poll(() => shown(other, [3, 0])).toBe("A4: 42, formula");
  await expect.poll(() => shown(other, [2, 0])).toBe("A3: #DIV/0!, formula");
  await type(other, [1, 0], "7");
  await expect.poll(() => shown(page, [2, 0])).toBe("A3: 3, formula");
  await other.close();
});

test("undo and redo recalculate, and survive reopening", async ({ page }) => {
  const wb = (await server.api<{ id: string }>("/api/workbooks", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: "Recalculation" }),
  })).id;
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("button", { name: "New blank sheet" }).click();
  await sheetReady(page);
  await type(page, [0, 0], "2");
  await type(page, [0, 1], "=A1*A1");
  await type(page, [0, 0], "5");
  await expect.poll(() => shown(page, [0, 1])).toBe("B1: 25, formula");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(() => shown(page, [0, 1])).toBe("B1: 4, formula");
  await page.keyboard.press("ControlOrMeta+Shift+z");
  await expect.poll(() => shown(page, [0, 1])).toBe("B1: 25, formula");
  await page.getByRole("button", { name: "Undo", exact: true }).click();
  await expect.poll(() => shown(page, [0, 1])).toBe("B1: 4, formula");
  await page.reload();
  await page.getByRole("tab", { name: /Sheet/ }).click();
  await expect.poll(() => shown(page, [0, 1])).toBe("B1: 4, formula");
  await type(page, [0, 0], "-3");
  await expect.poll(() => shown(page, [0, 1])).toBe("B1: 9, formula");
});

test("gate: a new user creates, imports, edits and reopens a table and a sheet with the UI alone", async ({ page }) => {
  await page.goto(server.url);
  await page.getByRole("button", { name: "New workbook" }).click();
  const create = page.getByRole("dialog", { name: "New workbook" });
  await create.getByLabel("Name").fill("Budget 2026");
  await create.getByRole("button", { name: "Create" }).click();
  await expect(page.getByRole("tab", { name: /Sheet 1/ })).toBeVisible();

  // Import a table.
  await getFile(page, { name: "costs.csv", mimeType: "text/csv", buffer: Buffer.from("item,cost\nrent,1200\nfood,350.5\n") });
  await page.getByRole("dialog", { name: "Get data" }).getByRole("button", { name: "Add to workbook" }).click();
  await expect(page.getByRole("tab", { name: /costs/ })).toBeVisible();
  // Import publishes the tab before the table view has finished opening.
  await expect(page.locator(".row-count").last()).toHaveText("2 rows");
  await type(page, [3, 0], "travel");
  await type(page, [3, 1], "99.5");
  await expect(page.locator(".row-count").last()).toHaveText("3 rows");

  // The blank sheet the workbook started with, next to it.
  await page.getByRole("tab", { name: /Sheet 1/ }).click();
  await sheetReady(page);
  await type(page, [0, 0], "1650");
  await type(page, [1, 0], "=A1/12");
  await expect.poll(() => shown(page, [1, 0])).toBe("A2: 137.5, formula");

  // Leave, come back from the home screen, and find both intact.
  await page.locator("button.brand").click();
  await page.locator(".wb-name", { hasText: "Budget 2026" }).click();
  await page.getByRole("tab", { name: /costs/ }).click();
  await expect(page.locator(".row-count").last()).toHaveText("3 rows");
  await expect.poll(() => shown(page, [3, 1])).toBe("B4, cost: 99.5");
  await page.getByRole("tab", { name: /Sheet/ }).click();
  await expect.poll(() => shown(page, [1, 0])).toBe("A2: 137.5, formula");
  // And after the server restarts.
  await server.stop("SIGTERM");
  await server.start();
  await page.reload();
  await page.getByRole("tab", { name: /Sheet/ }).click();
  await expect.poll(() => shown(page, [1, 0])).toBe("A2: 137.5, formula");
});
