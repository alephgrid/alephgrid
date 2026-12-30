// Picking references while a formula is typed (mouse, arrow keys, other sheets, edge scrolling),
// pasting whole tables from other spreadsheets, and the formula auditing tools.
import { expect, test, type Page } from "@playwright/test";
import { goToCell, menuCommand, Server, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

async function open(page: Page, name: string, inputs: [number, number, string][], more: string[] = []): Promise<WsClient> {
  const wb = await server.createWorkbook(name), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  for (const s of more) await ws.call("sheet_create", { name: s });
  await ws.call("sheet_set", { sheet: 0, inputs: inputs.map(([row, column, value]) => ({ row, column, value })) });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  return ws;
}

async function go(page: Page, address: string) {
  await goToCell(page, address);
  await expect(page.locator(".cell-ref")).toHaveText(address);
}

const input = async (ws: WsClient, row: number, column: number, sheet = 0) => ((await ws.call("sheet_cell_detail", { sheet, row, column })) as { input: string }).input;

test("arrow keys pick cells while a formula is typed in its cell; F2 gives them back to the caret", async ({ page }) => {
  const ws = await open(page, "Point", [[0, 0, "1"], [1, 0, "2"], [2, 0, "3"]]);
  await go(page, "B4");
  const editor = page.locator(".grid-editor");
  await page.keyboard.type("=SUM(");
  await page.keyboard.press("ArrowLeft");
  await expect(editor).toHaveValue("=SUM(A4");
  await page.keyboard.press("ArrowUp");
  await expect(editor).toHaveValue("=SUM(A3");
  await page.keyboard.press("Shift+ArrowUp"); await page.keyboard.press("Shift+ArrowUp");
  await expect(editor).toHaveValue("=SUM(A1:A3");
  await page.keyboard.press("F4");
  await expect(editor).toHaveValue("=SUM($A$1:$A$3");
  await page.keyboard.type(")*2");
  // Edit mode: the arrows move the caret.
  await page.keyboard.press("F2");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.type("1");
  await expect(editor).toHaveValue("=SUM($A$1:$A$3)*12");
  await page.keyboard.press("Enter");
  await expect.poll(() => input(ws, 3, 1)).toBe("=SUM($A$1:$A$3)*12");
  ws.close();
});

test("a formula typed in its cell can pick cells of another sheet", async ({ page }) => {
  const ws = await open(page, "Other sheet", [[0, 0, "1"]], ["Rates"]);
  await ws.call("sheet_set", { sheet: 1, inputs: [{ row: 1, column: 0, value: "7" }] });
  await go(page, "C3");
  await page.keyboard.type("=A1+");
  await page.getByRole("tab", { name: /^Rates/ }).click();
  await expect(page.locator(".formula-input")).toHaveValue("=A1+");
  await page.keyboard.press("ArrowDown");
  await expect(page.locator(".formula-input")).toHaveValue("=A1+Rates!A2");
  await page.keyboard.press("Enter");
  await expect.poll(() => input(ws, 2, 2)).toBe("=A1+Rates!A2");
  await expect(page.getByRole("tab", { name: /^Data/ })).toHaveAttribute("aria-selected", "true");
  ws.close();
});

test("a drag held at the bottom edge scrolls on", async ({ page }) => {
  const ws = await open(page, "Edge", [[0, 0, "1"]]);
  const box = (await page.locator(".grid-host").boundingBox())!;
  await page.mouse.move(box.x + 90, box.y + 60);
  await page.mouse.down();
  await page.mouse.move(box.x + 90, box.y + box.height - 3, { steps: 4 });
  await expect.poll(async () => Number(/:A(\d+)$/.exec((await page.locator(".cell-ref").textContent()) ?? "")?.[1] ?? 0)).toBeGreaterThan(Math.ceil(box.height / 24) + 20);
  await page.mouse.up();
  ws.close();
});

const TABLE = `<meta charset="utf-8"><table data-sheets-root="1"><colgroup><col width="180"><col width="60"></colgroup><tbody>`
  + `<tr><td colspan="2" style="text-align:center;font-size:18pt;border:1px solid #ff0000">Title</td></tr>`
  + `<tr><td data-sheets-value='{"1":3,"3":4}' style="vertical-align:middle;white-space:normal;border-bottom:3px double #000000">4</td>`
  + `<td data-sheets-value='{"1":3,"3":8}' data-sheets-formula="=R[0]C[-1]*2">8</td></tr></tbody></table>`;

test("a pasted table keeps merges, borders, alignment, size, formulas and, when asked, widths", async ({ page }) => {
  const ws = await open(page, "Table in", [[0, 0, "x"]]);
  await page.evaluate((html) => {
    navigator.clipboard.read = async () => [new ClipboardItem({ "text/plain": new Blob(["Title\t\n4\t8"], { type: "text/plain" }), "text/html": new Blob([html], { type: "text/html" }) })];
  }, TABLE);
  await go(page, "C3");
  await page.keyboard.press("ControlOrMeta+Alt+v");
  await page.getByRole("menuitem", { name: "All, keep column widths" }).click();
  await expect.poll(() => input(ws, 3, 3)).toBe("=C4*2");
  type Layout = { merged: unknown[]; columns: { index: number; size: number }[] };
  const layout = await ws.call("sheet_layout", { sheet: 0 }) as Layout;
  expect(layout.merged).toEqual([{ row: 2, column: 2, rows: 1, columns: 2 }]);
  expect(layout.columns.map((c) => [c.index, c.size])).toEqual([[2, 180], [3, 60]]);
  // One step takes all of it back.
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => { const l = await ws.call("sheet_layout", { sheet: 0 }) as Layout; return [l.merged.length, l.columns.length]; }).toEqual([0, 0]);
  expect(await input(ws, 3, 3)).toBe("");
  ws.close();
});

test("a formula is evaluated step by step", async ({ page }) => {
  const ws = await open(page, "Evaluate", [[0, 0, "2"], [0, 1, "3"], [0, 2, "=(A1+B1)*10"]]);
  await go(page, "C1");
  await menuCommand(page, "Formulas", /^Evaluate formula/);
  const panel = page.locator('[data-panel="evaluate"]');
  await expect(panel.locator(".formula-part")).toHaveText("A1");
  await expect(panel.locator(".formula-gives b")).toHaveText("2");
  await panel.getByRole("button", { name: "Next" }).click();
  await panel.getByRole("button", { name: "Next" }).click();
  await expect(panel.locator(".formula-gives b")).toHaveText("5");
  while (await panel.getByRole("button", { name: "Next" }).count()) await panel.getByRole("button", { name: "Next" }).click();
  await expect(panel.locator(".formula-gives")).toContainText("Result50");
  ws.close();
});

test("possible mistakes are marked, fixed or ignored", async ({ page }) => {
  const ws = await open(page, "Mistakes", [[0, 0, "'12"], [1, 0, "=1/0"]]);
  const button = page.locator(".cell-check");
  await expect(button).toHaveAttribute("aria-label", "A1: Number stored as text");
  await button.click();
  await page.getByRole("button", { name: "Make it a number" }).click();
  await expect.poll(() => input(ws, 0, 0)).toBe("12");
  await expect(button).toBeHidden();
  await go(page, "A2");
  await expect(button).toBeVisible();
  await button.click();
  await page.getByRole("button", { name: "Ignore" }).click();
  await expect(button).toBeHidden();
  await page.reload();
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await menuCommand(page, "Formulas", /^Possible mistakes/);
  await expect(page.locator('[data-panel="checks"]')).toContainText("Nothing found in Data.");
  await expect(page.getByRole("button", { name: "Show 1 ignored" })).toBeVisible();
  ws.close();
});

test("watched cells keep their value in view", async ({ page }) => {
  const ws = await open(page, "Watch", [[0, 0, "2"], [0, 1, "=A1*2"]], ["Else"]);
  await go(page, "B1");
  await menuCommand(page, "Formulas", /^Watch cells/);
  const panel = page.locator('[data-panel="watch"]');
  await panel.getByRole("button", { name: "Watch the selected cells" }).click();
  await expect(panel.locator(".watch-value")).toHaveText("4");
  await page.getByRole("tab", { name: /^Else/ }).click();
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "5" }] });
  await expect(panel.locator(".watch-value")).toHaveText("10was 4");
  await panel.locator(".side-rule").click();
  await expect(page.locator(".cell-ref")).toHaveText("B1");
  ws.close();
});

test("go to special finds blanks and writes in all of them", async ({ page }) => {
  const ws = await open(page, "Special", [[0, 0, "1"], [2, 0, "3"], [4, 0, "5"]]);
  await page.locator(".grid-host").focus();
  for (let i = 0; i < 4; i++) await page.keyboard.press("Shift+ArrowDown");
  await menuCommand(page, "Edit", /^Go to special/);
  const panel = page.locator('[data-panel="special"]');
  await panel.getByRole("button", { name: "Find cells" }).click();
  await expect(panel).toContainText("2 cells in 2 blocks in A1:A5.");
  await expect(page.locator(".cell-ref")).toHaveText("A2");
  await panel.getByRole("button", { name: "Next" }).click();
  await expect(page.locator(".cell-ref")).toHaveText("A4");
  await panel.getByLabel("Write in all of them").fill("0");
  await panel.getByRole("button", { name: "Write" }).click();
  await expect.poll(async () => [await input(ws, 1, 0), await input(ws, 3, 0)]).toEqual(["0", "0"]);
  ws.close();
});

/** Open A1 in its cell or in the formula bar, change the hour from 09 to 10 in the text that is
 *  there, and press Enter. The text may hold more than the cell shows, or not. */
async function laterByAnHour(page: Page, way: "F2" | "the formula bar") {
  await go(page, "A1");
  const field = page.locator(way === "F2" ? ".grid-editor" : ".formula-input");
  if (way === "F2") await page.keyboard.press("F2"); else await field.click();
  await expect(field).toHaveValue(/09:15/);
  await field.fill((await field.inputValue()).replace("09:15", "10:15"));
  await field.press("Enter");
}

/** A1 holds this and shows `hh:mm`. What it shows, all that it holds, and its day, once they are there. */
async function timeInA1(page: Page, name: string, holds: string) {
  const ws = await open(page, name, [[0, 0, holds], [0, 1, '=TEXT(A1,"yyyy-mm-dd hh:mm:ss")'], [0, 2, '=TEXT(A1,"hh:mm:ss")'], [0, 3, "=INT(A1)"]]);
  await ws.call("sheet_style", { sheet: 0, area: { row: 0, column: 0, rows: 1, columns: 1 }, style: { num_fmt: "hh:mm" } });
  const row = async () => {
    const block = await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 1, column_count: 4 });
    return [0, 1, 2, 3].map((c): string => block.rows[0]?.[c]?.[0] ?? "");
  };
  return { ws, row };
}

for (const way of ["F2", "the formula bar"] as const) {
  test(`issue_300: a time edited with ${way} keeps the date and the seconds that its cell does not show`, async ({ page }) => {
    const { ws, row } = await timeInA1(page, "Hidden date", "2027-01-04 09:15:42");
    expect((await row()).slice(0, 2)).toEqual(["09:15", "2027-01-04 09:15:42"]);
    await laterByAnHour(page, way);
    await expect.poll(async () => (await row())[0]).toBe("10:15");
    expect((await row())[1]).toBe("2027-01-04 10:15:42");
    ws.close();
  });
}

// Right today, and has to stay.
test("a cell that holds only a time is edited as a time and gets no date", async ({ page }) => {
  const { ws, row } = await timeInA1(page, "Only a time", "09:15");
  await go(page, "A1");
  await expect(page.locator(".formula-input")).toHaveValue("09:15");
  await laterByAnHour(page, "F2");
  await expect.poll(async () => (await row())[0]).toBe("10:15");
  expect((await row()).slice(2)).toEqual(["10:15:00", "0"]);
  ws.close();
});
