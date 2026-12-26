// Everyday work on cells: AutoSum, lines in a cell, inserting and deleting cells, sorting by
// several levels and by colour, patterns in Find, dates by key. Results are read from the server.

import { expect, test, type Page } from "@playwright/test";
import { Server } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
// The server keeps only as many workbooks open as its memory allows: a test lets go of its own.
const connected: { close(): void }[] = [];
test.afterEach(() => { for (const ws of connected.splice(0)) ws.close(); });

type Ws = Awaited<ReturnType<Server["connect"]>>;

async function setUp(page: Page, rows: string[][]): Promise<{ ws: Ws; cells: (r0: number, rows: number, c: number) => Promise<string[]> }> {
  const wb = await server.createWorkbook("Everyday"), ws = await server.connect(wb);
  connected.push(ws);
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_set", { sheet: 0, inputs: rows.flatMap((line, row) => line.map((value, column) => ({ row, column, value })).filter((i) => i.value)) });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^S/ }).click();
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  const cells = async (r0: number, n: number, c: number) => {
    const block = await ws.call("sheet_fetch", { sheet: 0, row_start: r0, row_count: n, column_count: c + 1 });
    return Array.from({ length: n }, (_, r) => String(block.rows?.[r]?.[c]?.[0] ?? ""));
  };
  return { ws, cells };
}
const press = async (page: Page, key: string, times = 1) => { for (let i = 0; i < times; i++) await page.keyboard.press(key); };
const pick = async (page: Page, name: string, option: string) => {
  await page.getByRole("combobox", { name, exact: true }).click();
  await page.getByRole("option", { name: option, exact: true }).click();
};

test("Alt+= offers the block above and totals every column of a selection", async ({ page }) => {
  const { cells } = await setUp(page, [["Jan", "Feb"], ["1", "10"], ["2", "20"], ["3", "30"]]);
  await press(page, "ArrowDown", 4);
  await press(page, "Alt+=");
  await expect(page.locator(".grid-editor")).toHaveValue("=SUM(A2:A4)");
  await press(page, "Enter");
  await expect.poll(() => cells(4, 1, 0)).toEqual(["6"]);
  await press(page, "ControlOrMeta+z");
  await expect.poll(() => cells(4, 1, 0)).toEqual([""]);
  await press(page, "ControlOrMeta+Home");
  await press(page, "ArrowDown");
  await press(page, "Shift+ArrowDown", 3);
  await press(page, "Shift+ArrowRight");
  await press(page, "Alt+=");
  await expect.poll(async () => [...await cells(4, 1, 0), ...await cells(4, 1, 1)]).toEqual(["6", "60"]);
});

/** The page hears the answers to its reads of cells late, as on a slow computer. */
const slowReads = (page: Page, ms: number) => page.routeWebSocket(/\/ws\//, (ws) => {
  const up = ws.connectToServer(), ids = new Set<number>();
  ws.onMessage((m) => { const x = JSON.parse(String(m)) as { id: number; op: string }; if (x.op === "sheet_fetch") ids.add(x.id); up.send(m); });
  up.onMessage((m) => { if (typeof m === "string" && ids.has((JSON.parse(m) as { id: number }).id)) setTimeout(() => ws.send(m), ms); else ws.send(m); });
});

test("Alt+= right after an Undo sums the cells as they are then", async ({ page }) => {
  await slowReads(page, 500);
  const { cells } = await setUp(page, [["1"], ["2"], ["3"]]);
  await expect(page.locator(".formula-input")).toHaveValue("1");
  await press(page, "Shift+ArrowDown", 3);
  await press(page, "Alt+=");
  await expect.poll(() => cells(3, 1, 0)).toEqual(["6"]);
  await press(page, "ControlOrMeta+z");
  await expect.poll(() => cells(3, 1, 0)).toEqual([""]);
  await press(page, "ControlOrMeta+Home");
  await press(page, "Shift+ArrowDown", 3);
  await press(page, "Alt+=");
  await expect.poll(() => cells(3, 1, 0)).toEqual(["6"]);
  await expect(page.locator(".toasts")).not.toContainText("someone else");
});

test("a value typed right after an Undo is saved, and nobody else is blamed", async ({ page }) => {
  await slowReads(page, 500);
  const { cells } = await setUp(page, [["1"]]);
  await expect(page.locator(".formula-input")).toHaveValue("1");
  await page.keyboard.type("2");
  await press(page, "Enter");
  await expect.poll(() => cells(0, 1, 0)).toEqual(["2"]);
  await press(page, "ControlOrMeta+z");
  await expect.poll(() => cells(0, 1, 0)).toEqual(["1"]);
  await press(page, "ArrowUp");
  await page.keyboard.type("3");
  await press(page, "Enter");
  await expect.poll(() => cells(0, 1, 0)).toEqual(["3"]);
  await expect(page.locator(".toasts")).not.toContainText("someone else");
});

test("Alt+Enter starts a line in the cell and in the opened formula bar", async ({ page }) => {
  const { cells, ws } = await setUp(page, [[""]]);
  await page.keyboard.type("one");
  await press(page, "Alt+Enter");
  await page.keyboard.type("two");
  await press(page, "Enter");
  await expect.poll(() => cells(0, 1, 0)).toEqual(["one\ntwo"]);
  await press(page, "ArrowUp");
  await press(page, "ControlOrMeta+Shift+u");
  await expect(page.locator(".formula-bar")).toHaveClass(/open/);
  const input = page.locator(".formula-input");
  await expect(input).toHaveValue("one\ntwo");
  await input.focus();
  await press(page, "ControlOrMeta+End");
  await press(page, "Alt+Enter");
  await page.keyboard.type("three");
  await press(page, "Enter");
  await expect.poll(() => cells(0, 1, 0)).toEqual(["one\ntwo\nthree"]);
  await ws.call("step_undo", {});
});

test("cells are inserted and deleted, and formulas follow", async ({ page }) => {
  const { cells } = await setUp(page, [["1", "x", "=SUM(A1:A3)"], ["2", "y"], ["3", "z"]]);
  await press(page, "ArrowDown");
  await press(page, "ControlOrMeta+Shift+=");
  const insert = page.getByRole("dialog", { name: "Insert cells" });
  await insert.getByRole("radio", { name: "Shift cells down" }).check();
  await insert.getByRole("button", { name: "Insert", exact: true }).click();
  await expect.poll(() => cells(0, 4, 0)).toEqual(["1", "", "2", "3"]);
  expect(await cells(0, 3, 1)).toEqual(["x", "y", "z"]);
  expect(await cells(0, 1, 2)).toEqual(["6"]);
  // The dialog is there until the sheet is read again, and keys are its own until then.
  await expect(insert).toBeHidden();
  await expect(page.locator(".grid-host")).toBeFocused();
  await press(page, "ControlOrMeta+-");
  const del = page.getByRole("dialog", { name: "Delete cells" });
  await del.getByRole("radio", { name: "Shift cells up" }).check();
  await del.getByRole("button", { name: "Delete", exact: true }).click();
  await expect.poll(() => cells(0, 3, 0)).toEqual(["1", "2", "3"]);
});

test("the sort dialog takes levels and a list, and keeps the headings", async ({ page }) => {
  const { cells } = await setUp(page, [["Day", "N"], ["Tuesday", "1"], ["Monday", "2"], ["Tuesday", "3"], ["Monday", "4"]]);
  await press(page, "ControlOrMeta+Shift+k");
  await page.keyboard.type("Sort by several levels");
  await press(page, "Enter");
  const dialog = page.getByRole("dialog", { name: "Sort" });
  await expect(dialog.getByRole("checkbox", { name: "First row has column names" })).toBeChecked();
  await pick(page, "Order of level 1", "Days of the week");
  await dialog.getByRole("button", { name: "Add level" }).click();
  await pick(page, "Order of level 2", "Largest to smallest");
  await dialog.getByRole("button", { name: "Sort", exact: true }).click();
  await expect.poll(() => cells(0, 5, 1)).toEqual(["N", "4", "2", "3", "1"]);
  // The grid has the focus again: undo takes the sort back.
  await expect(dialog).toBeHidden();
  await press(page, "ControlOrMeta+z");
  await expect.poll(() => cells(0, 5, 1)).not.toEqual(["N", "4", "2", "3", "1"]);
});

test("a range is filtered by cell color, and Ctrl+Shift+L takes the filter off", async ({ page }) => {
  const { ws } = await setUp(page, [["Name"], ["a"], ["b"], ["c"]]);
  await ws.call("sheet_style", { sheet: 0, area: { row: 2, column: 0, rows: 1, columns: 1 }, style: { fill: "#FF0000" } });
  const hidden = async () => ((await ws.call("sheet_layout", { sheet: 0 })).rows as { index: number; hidden: boolean }[]).filter((r) => r.hidden).map((r) => r.index);
  await press(page, "ControlOrMeta+Shift+l");
  await page.getByRole("group", { name: "Cell color" }).getByRole("button").filter({ hasNotText: "No fill" }).click();
  await page.getByRole("menuitem", { name: "Show only these rows" }).click();
  await expect.poll(hidden).toEqual([1, 3]);
  await press(page, "ControlOrMeta+Shift+l");
  await expect.poll(hidden).toEqual([]);
});

test("find takes wildcards and regular expressions", async ({ page }) => {
  const { cells } = await setUp(page, [["cat 12"], ["cut 7"], ["dog 5"]]);
  await press(page, "ControlOrMeta+Shift+h");
  const bar = page.locator(".find-bar");
  await bar.getByRole("searchbox", { name: "Find" }).fill("c?t");
  await expect(bar.getByRole("status")).toHaveText("2 matches");
  await bar.getByRole("button", { name: "Regular expression" }).click();
  await bar.getByRole("searchbox", { name: "Find" }).fill("([a-z]+) (\\d+)");
  await bar.getByRole("textbox", { name: "Replace with" }).fill("$2 $1");
  await bar.getByRole("button", { name: "Preview" }).click();
  await bar.getByRole("button", { name: "Replace all" }).click();
  await expect.poll(() => cells(0, 3, 0)).toEqual(["12 cat", "7 cut", "5 dog"]);
});

test("Ctrl+; writes a date that stays", async ({ page }) => {
  const { ws } = await setUp(page, [[""]]);
  await press(page, "ControlOrMeta+;");
  await expect.poll(async () => (await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 1, column_count: 1 })).rows?.[0]?.[0]?.[0] ?? "").toMatch(/\d/);
});
