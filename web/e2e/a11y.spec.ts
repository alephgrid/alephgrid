// 2.09: the canvas grid is exposed as an ARIA grid with an active cell, focus is visible,
// keyboard users can reach and leave every control, and axe finds no serious problems.

import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { Server } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

/** A fresh workbook with a small `people` table, so tests do not affect each other. */
async function workbook(): Promise<string> {
  const id = (await server.api<{ id: string }>("/api/workbooks", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: "Accessible" }),
  })).id;
  await server.api(`/api/workbooks/${id}/import?filename=people.csv`, { method: "POST", body: "id,name\n1,Ada\n2,Linus\n" });
  return id;
}

async function seriousViolations(page: Page): Promise<string[]> {
  const results = await new AxeBuilder({ page }).analyze();
  return results.violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.help} (${v.nodes.map((n) => n.target.join(" ")).join(", ")})`);
}

test("home and workbook pages have no serious axe violations", async ({ page }) => {
  const wb = await workbook();
  await page.goto(server.url);
  await expect(page.locator(".wb-row", { hasText: "Accessible" }).first()).toBeVisible();
  expect(await seriousViolations(page)).toEqual([]);
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".status-dot.status-open")).toBeVisible();
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
  expect(await seriousViolations(page)).toEqual([]);
  // A dialog.
  await page.getByRole("button", { name: "Filter", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Filter rows" })).toBeVisible();
  expect(await seriousViolations(page)).toEqual([]);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  // A sheet, and the SQL panel.
  await page.getByRole("button", { name: "New sheet", exact: true }).click();
  await page.getByRole("menuitem", { name: /New sheet/ }).click();
  await expect(page.getByRole("grid", { name: /Sheet/ })).toBeVisible();
  expect(await seriousViolations(page)).toEqual([]);
});

test("grid exposes the active cell and announces moves", async ({ page }) => {
  const wb = await workbook();
  await page.goto(`${server.url}/w/${wb}`);
  const grid = page.getByRole("grid", { name: "Sheet people" });
  // The Table stands on a sheet, which goes on past its two columns and its rows.
  await expect(grid).toHaveAttribute("aria-rowcount", "1001");
  await expect(grid).toHaveAttribute("aria-colcount", "26");
  await grid.focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowRight");
  const active = page.locator(`#${await grid.getAttribute("aria-activedescendant")}`);
  await expect(active).toHaveAttribute("role", "gridcell");
  await expect(active).toHaveAttribute("aria-label", "B3, name: Linus");
  await expect(page.locator("body > [aria-live]")).toHaveText("B3, name: Linus");
  await page.keyboard.press("Shift+ArrowUp");
  await expect(page.locator("body > [aria-live]")).toHaveText("B2, name: Ada. 2 by 1 selected");
});

test("keyboard focus is visible and Tab can leave the grid", async ({ page }) => {
  const wb = await workbook();
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".status-dot.status-open")).toBeVisible();
  // Reach the grid with the keyboard from the formula bar.
  await expect(page.getByRole("grid", { name: "Sheet people" })).toHaveAttribute("aria-colcount", "26");
  // Before the bar has the text of the cell, a Tab in it ends the wait for that.
  await expect(page.locator(".formula-input")).not.toHaveValue("");
  await page.locator(".formula-input").focus();
  const grid = page.locator(".grid-host");
  // The selection is where the focus shows (DESIGN.md): two pixels of the focus colour, grey while
  // something else has the focus. It is painted, so its pixels are counted.
  const painted = () => page.evaluate(() => {
    const c = document.querySelector<HTMLCanvasElement>(".grid-canvas")!, g = c.getContext("2d")!;
    g.save(); g.fillStyle = getComputedStyle(document.documentElement).getPropertyValue("--focus").trim();
    const hex = String(g.fillStyle); g.restore();
    const [r, gr, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)), d = g.getImageData(0, 0, c.width, c.height).data;
    let n = 0;
    for (let i = 0; i < d.length; i += 4) if (d[i] === r && d[i + 1] === gr && d[i + 2] === b) n++;
    return n;
  });
  // The Table's source, and the button that opens the formula bar to more lines, stand between them.
  await page.keyboard.press("Tab");
  await expect(page.getByRole("group", { name: "Source of this table" }).getByRole("button")).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(page.getByRole("button", { name: "Show more lines of the formula bar" })).toBeFocused();
  await page.waitForTimeout(100);
  const without = await painted();
  await page.keyboard.press("Tab");
  await expect(grid).toBeFocused();
  // Two pixels around a cell of about 88 by 24.
  await expect.poll(painted).toBeGreaterThan(without + 300);
  // Tab moves between cells, and leaves the grid at the last column.
  for (let i = 0; i < 25; i++) await page.keyboard.press("Tab");
  await expect(page.locator(".cell-ref")).toHaveText("Z2");
  await expect(grid).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(grid).not.toBeFocused();
});

test("loading a workbook focuses the grid, but not when the user has moved focus already", async ({ page }) => {
  const wb = await workbook();
  // Slow replies keep the workbook loading long enough to focus something else first.
  await page.routeWebSocket(/\/ws/, (ws) => {
    const srv = ws.connectToServer();
    srv.onMessage((m) => { setTimeout(() => ws.send(m), 300); });
  });
  await page.goto(`${server.url}/w/${wb}`);
  const add = page.getByRole("button", { name: "New sheet", exact: true });
  await add.focus();
  await expect(page.locator(".row-count-text")).toHaveText("2 rows");
  await expect(page.locator(".busy")).toBeHidden();
  // Focus would move right after the table opens; give it the chance before checking.
  await page.waitForTimeout(200);
  await expect(add).toBeFocused();
  // With nothing focused, the grid takes focus once the table opens.
  await page.reload();
  await expect(page.locator(".row-count-text")).toHaveText("2 rows");
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeFocused();
});

test("tabs use arrow keys and menus are keyboard operable", async ({ page }) => {
  const wb = await workbook();
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".status-dot.status-open")).toBeVisible();
  // Add a sheet from the keyboard: the "+" menu opens with its first item focused.
  const add = page.getByRole("button", { name: "New sheet", exact: true });
  await add.focus();
  await page.keyboard.press("Enter");
  const items = page.getByRole("menuitem");
  await expect(items.first()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(add).toBeFocused();
  await page.keyboard.press("Enter");
  await page.getByRole("menuitem", { name: /New sheet/ }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("tab", { name: /Sheet/ })).toHaveAttribute("aria-selected", "true");

  // Arrow keys move between tabs and select them.
  await page.getByRole("tab", { name: /Sheet/ }).focus();
  await page.keyboard.press("ArrowLeft");
  const people = page.getByRole("tab", { name: /people/ });
  await expect(people).toHaveAttribute("aria-selected", "true");
  await expect(people).toBeFocused();
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
});
