// Pivot tables on a sheet: made from a Table, changed in the field panel, read-only, live, and
// taken back.

import { expect, test, type Page } from "@playwright/test";
import { Server, goToCell, menuCommand } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

async function setUp(page: Page) {
  const wb = await server.createWorkbook("Pivot"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "orders", sql: "SELECT i AS id, CASE WHEN i % 3 = 0 THEN 'north' ELSE 'south' END AS region, 2024 + i % 2 AS year, (i * 10)::DOUBLE AS amount FROM range(1, 31) r(i)" });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /orders/ }).click();
  await goToCell(page, "B2");
  await menuCommand(page, "Insert", /^Pivot table…/);
  await page.getByRole("dialog").getByRole("button", { name: "Insert", exact: true }).click();
  await expect(page.locator('[data-panel="pivot"]')).toBeVisible();
  const sheet = (await ws.call("sheets")).find((s: { name: string }) => s.name.startsWith("Pivot")).index;
  const cell = async (r: number, c: number) => (await ws.call("sheet_fetch", { sheet, row_start: r, row_count: 1, column_count: c + 1 })).rows[0]?.[c]?.[0] ?? "";
  return { ws, sheet, cell, pivot: async () => (await ws.call("sheet_pivots", { sheet }))[0] };
}
const add = async (page: Page, field: string, place: string) => {
  await page.locator(".pivot-field", { hasText: field }).click();
  await page.getByRole("menu", { name: field }).getByText(`Add to ${place}`).click();
  await expect(page.locator(`[data-place="${place.toLowerCase()}"] .pivot-chip`).last()).toContainText(field);
};

test("fields make the result, and each change is one undo step", async ({ page }) => {
  const { ws, cell, pivot } = await setUp(page);
  await add(page, "region", "Rows");
  await add(page, "amount", "Values");
  await expect.poll(() => cell(1, 1)).toBe("1,650");
  await page.locator(".pivot-field", { hasText: "year" }).dragTo(page.locator('[data-place="columns"]'));
  await expect.poll(() => cell(0, 1)).toBe("year");
  expect(await cell(1, 3)).toBe("Grand total");
  await page.locator('[data-place="values"] .pivot-chip').click();
  await page.getByRole("menuitem", { name: "Show values as" }).click();
  await page.getByText("Percent of grand total").click();
  await expect.poll(() => cell(4, 3)).toBe("100.0%");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await pivot()).spec.values[0].show).toBe("plain");
  ws.close();
});

test("a tick puts a field in and takes it out, and the rows behind a number lead back", async ({ page }) => {
  const { ws, cell, pivot } = await setUp(page);
  await page.getByRole("checkbox", { name: "Use region" }).check();
  await expect.poll(async () => (await pivot()).spec.rows.length).toBe(1);
  await page.getByRole("checkbox", { name: "Use amount" }).check();
  await expect.poll(async () => (await pivot()).spec.values.length).toBe(1);
  await page.getByRole("checkbox", { name: "Use year" }).check();
  await expect.poll(async () => (await pivot()).spec.values.length).toBe(2);
  await page.getByRole("checkbox", { name: "Use year" }).uncheck();
  await expect.poll(async () => (await pivot()).spec.values.length).toBe(1);
  await expect.poll(() => cell(1, 1)).toBe("1,650");
  await goToCell(page, "B2");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("Shift+F10");
  await page.getByRole("menuitem", { name: /^Show the rows behind this number/ }).click();
  await expect(page.getByRole("tab", { name: /orders/ })).toHaveAttribute("aria-selected", "true");
  await expect.poll(async () => (await ws.call("sheets")).flatMap((s: any) => s.tables ?? [])[0].row_count).toBe(10);
  await page.getByRole("button", { name: "Back to pivot table" }).click();
  await expect(page.getByRole("tab", { name: /^Pivot/ })).toHaveAttribute("aria-selected", "true");
  await expect.poll(async () => (await ws.call("sheets")).flatMap((s: any) => s.tables ?? [])[0].row_count).toBe(30);
  ws.close();
});

test("a field keeps its tick while the change is on its way, and the panel is read again", async ({ page }) => {
  // Answers of these operations are held, and let go by hand.
  const held = new Map<string, (() => void)[]>();
  const go = (op: string) => { const all = held.get(op) ?? []; held.delete(op); for (const send of all) send(); };
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer(), ops = new Map<number, string>();
    client.onMessage((m) => { const { id, op } = JSON.parse(String(m)); ops.set(id, op); srv.send(m); });
    srv.onMessage((m) => { const op = ops.get(JSON.parse(String(m)).id), wait = op ? held.get(op) : undefined; if (wait) wait.push(() => client.send(m)); else client.send(m); });
  });
  const { ws, pivot } = await setUp(page), year = page.getByRole("checkbox", { name: "Use year" });
  await expect(year).toBeEnabled();
  held.set("pivot_columns", []);
  await page.getByRole("checkbox", { name: "Use amount" }).check();
  await expect.poll(async () => (await pivot()).spec.values.length).toBe(1);
  // The panel asks for the fields again after the first change.
  await expect.poll(() => held.get("pivot_columns")!.length).toBeGreaterThan(0);
  await expect(page.locator('[data-place="values"] .pivot-chip')).toHaveCount(1);
  // Nor does the page hear of the change in another way.
  held.set("pivot_set", []); held.set("sheet_pivots", []);
  await year.check();
  await expect.poll(async () => (await pivot()).spec.values.length).toBe(2);
  go("pivot_columns");
  await page.waitForTimeout(300);
  await expect(year).toBeChecked();
  await year.uncheck();
  go("sheet_pivots");
  go("pivot_set");
  await expect.poll(async () => (await pivot()).spec.values.length).toBe(1);
  await expect(year).not.toBeChecked();
  await expect(page.locator('[data-place="values"] .pivot-chip')).toHaveCount(1);
  ws.close();
});

test("its cells refuse typing, follow the table, and show their rows", async ({ page }) => {
  const { ws, cell, pivot } = await setUp(page);
  await add(page, "region", "Rows");
  await add(page, "amount", "Values");
  await expect.poll(() => cell(3, 1)).toBe("4,650");
  await goToCell(page, "B2");
  await page.keyboard.type("7");
  // The card of a locked cell, with the way to what can be changed.
  const card = page.locator(".lock-popover");
  await expect(card).toContainText("belongs to a pivot table");
  await card.getByRole("button", { name: "Pivot table fields" }).click();
  await expect(card).toHaveCount(0);
  await expect(page.locator('[data-panel="pivot"]')).toBeVisible();
  const own = await ws.call("open_view", { spec: { table: "orders", sort: [], filters: [] } });
  await ws.call("edit", { view_id: own.view_id, edits: [{ row: 0, column: "amount", value: "1010" }] });
  await expect.poll(() => cell(3, 1)).toBe("5,650");
  expect((await pivot()).problem).toBeUndefined();
  ws.close();
});

test("deleting it clears its cells, and undo brings it back", async ({ page }) => {
  const { ws, cell, pivot } = await setUp(page);
  await add(page, "region", "Rows");
  await page.locator('[data-panel="pivot"]').getByRole("button", { name: "Delete…" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete" }).click();
  await expect.poll(() => cell(0, 0)).toBe("");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await pivot())?.spec.rows.length).toBe(1);
  ws.close();
});
