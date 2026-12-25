// The screens of editing, formats and inserts: what a person sees is what is done.
import { expect, test, type Page } from "@playwright/test";
import { goToCell, menuCommand, Server, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
// An open connection keeps its workbook open, and the server holds two at a time.
let held: WsClient | null = null;
test.afterEach(() => { held?.close(); held = null; });

type Col = [string, ...string[]];
async function book(page: Page, name: string, rows: Col[]) {
  const wb = await server.createWorkbook(name), ws = held = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: rows.flatMap((r, row) => r.map((value, column) => ({ row, column, value }))) });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  const cell = async (row: number, column: number) => (await ws.call("sheet_fetch", { sheet: 0, row_start: row, row_count: 1, column_count: 10 })).rows[0]?.[column]?.[0] ?? "";
  return { ws, cell };
}
const area = (row: number, column: number, rows = 1, columns = 1) => ({ row, column, rows, columns });

test("Replace all does what the fields say now, not what an earlier preview showed", async ({ page }) => {
  const { cell } = await book(page, "Replace", [["north"], ["south"]]);
  await page.keyboard.press("ControlOrMeta+Shift+h");
  const bar = page.locator(".find-bar");
  const undo = bar.getByRole("button", { name: "Undo replace" });
  await bar.getByLabel("Find", { exact: true }).fill("north");
  await bar.getByRole("textbox", { name: /^Replace/ }).fill("wrong");
  await bar.getByRole("button", { name: "Preview" }).click();
  await expect(bar).toContainText("1 cell will change");
  await expect(undo).toHaveCount(0);
  await bar.getByLabel("Find", { exact: true }).fill("south");
  await bar.getByRole("textbox", { name: /^Replace/ }).fill("right");
  await bar.getByRole("button", { name: "Replace all" }).click();
  await expect.poll(() => cell(1, 0)).toBe("right");
  expect(await cell(0, 0)).toBe("north");
  await undo.click();
  await expect.poll(() => cell(1, 0)).toBe("south");
});

test("a pattern that cannot be read is said at its field, and nothing can be replaced", async ({ page }) => {
  await book(page, "Pattern", [["one"]]);
  await page.keyboard.press("ControlOrMeta+Shift+h");
  const bar = page.locator(".find-bar"), find = bar.getByLabel("Find", { exact: true });
  await bar.getByRole("button", { name: "Regular expression" }).click();
  await find.fill("(o");
  await expect(find).toHaveAttribute("aria-invalid", "true");
  await expect(find).toHaveAccessibleDescription(/bracket/);
  await expect(bar.getByRole("button", { name: "Replace all" })).toBeDisabled();
  await find.fill("(o)");
  await expect(find).not.toHaveAttribute("aria-invalid", "true");
  await expect(bar.getByRole("button", { name: "Replace all" })).toBeEnabled();
});

test("a border goes where the box is clicked, and a fill is chosen from the open colors", async ({ page }) => {
  const { ws } = await book(page, "Borders", [["1", "2"], ["3", "4"]]);
  const style = async (row: number, column: number) => (await ws.call("sheet_fetch", { sheet: 0, row_start: row, row_count: 1, column_count: column + 1 })).styles?.find((s) => s.row === row && s.column === column)?.style;
  await page.keyboard.press("ControlOrMeta+1");
  const d = page.getByRole("dialog", { name: /^Format cells/ });
  await d.getByRole("tab", { name: "Border" }).click();
  await d.getByRole("radio", { name: "Thick" }).click();
  await d.locator(".fc-box").click({ position: { x: 120, y: 118 } });
  await expect(d.getByRole("button", { name: "Bottom border" })).toHaveAttribute("aria-pressed", "true");
  await d.getByRole("tab", { name: "Fill" }).click();
  await d.getByRole("button", { name: "Light green" }).focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Enter");
  await expect(d.getByRole("button", { name: "Light blue" })).toHaveAttribute("aria-pressed", "true");
  await d.getByRole("button", { name: "Apply" }).click();
  await expect.poll(async () => (await style(0, 0))?.lines?.b?.style).toBe("thick");
  expect((await style(0, 0))?.lines?.t).toBeFalsy();
  expect((await style(0, 0))?.fill).toBeTruthy();
});

const rule = (a: ReturnType<typeof area>, value: string, color: string) => ({ area: a, condition: "greater" as const, value, color });

test("a color rule of a sheet is changed, moved and taken away", async ({ page }) => {
  const { ws } = await book(page, "Rules", [["1"], ["2"], ["3"]]);
  await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [rule(area(0, 0, 3), "1", "#D5EFE4"), rule(area(0, 0, 2), "2", "#FBDDD9")], validations: [] } });
  const rules = async () => (await ws.call("sheet_rules", { sheet: 0 })).colors;
  await page.reload();
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await menuCommand(page, "Format", /^Conditional formatting/);
  const panel = page.getByRole("complementary", { name: "Conditional formatting" });
  await expect(panel.getByRole("button", { name: "Move the rule on A1:A3 up" })).toBeDisabled();
  await panel.getByRole("button", { name: "Move the rule on A1:A3 down" }).click();
  await expect.poll(async () => (await rules()).map((r) => r.value)).toEqual(["2", "1"]);
  // At the end of the list the way back has the focus.
  await expect(panel.getByRole("button", { name: "Move the rule on A1:A3 up" })).toBeFocused();
  await panel.getByRole("button", { name: /^A1:A3/ }).click();
  await expect(panel.getByLabel("Range")).toHaveValue("A1:A3");
  await panel.getByLabel("Range").fill("A1:B3");
  await panel.getByLabel("Value", { exact: true }).fill("7");
  await panel.getByRole("button", { name: "Save rule" }).click();
  await expect.poll(async () => (await rules())[1]).toMatchObject({ value: "7", area: area(0, 0, 3, 2), color: "#D5EFE4" });
  expect(await rules()).toHaveLength(2);
  await panel.getByRole("button", { name: /^A1:A2/ }).click();
  await panel.getByRole("button", { name: "Remove rule" }).click();
  await expect.poll(async () => (await rules()).map((r) => r.value)).toEqual(["7"]);
});

test("a color rule of a Table is changed and moved in the same way", async ({ page }) => {
  const wb = await server.createWorkbook("Table rules"), ws = held = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "orders", sql: "SELECT i AS id, i * 10 AS amount FROM range(1, 9) t(i)" });
  const now = await ws.call("presentation", { table: "orders" });
  await ws.call("save_presentation", { table: "orders", presentation: { ...now, colors: [{ column: "amount", condition: "greater", value: "10", color: "#D5EFE4" }, { column: "id", condition: "greater", value: "3", color: "#FBDDD9" }] } });
  const colors = async () => ((await ws.call("presentation", { table: "orders" })).colors ?? []).map((r) => `${r.column} ${r.value}`);
  await page.goto(`${server.url}/w/${wb}`);
  await goToCell(page, "A2");
  await menuCommand(page, "Format", /^Conditional formatting/);
  const panel = page.getByRole("complementary", { name: "Conditional formatting" });
  // The last one kept is the first in the list: it is the one that counts.
  await expect(panel.getByRole("listitem").first()).toContainText("id");
  await panel.getByRole("button", { name: "Move the rule on amount up" }).click();
  await expect.poll(colors).toEqual(["id 3", "amount 10"]);
  await panel.getByRole("button", { name: /^amount/ }).click();
  await panel.getByLabel("Value", { exact: true }).fill("50");
  await panel.getByRole("button", { name: "Save rule" }).click();
  await expect.poll(colors).toEqual(["id 3", "amount 50"]);
});

test("a value that a rule refuses stays at hand, with the cell selected", async ({ page }) => {
  const { ws, cell } = await book(page, "Refused", [["State"], ["Done"]]);
  await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [], validations: [{ area: area(1, 0, 3), kind: "list", list: ["Waiting", "Done"] }] } });
  await page.reload();
  await goToCell(page, "A2");
  await page.keyboard.type("Finished");
  await page.keyboard.press("Enter");
  const said = page.getByRole("alertdialog", { name: "Value not allowed" });
  await expect(said).toContainText("“Finished” is not allowed in A2. Use Waiting or Done.");
  await expect(page.locator(".cell-ref")).toHaveText("A2");
  await said.getByRole("button", { name: "Edit again" }).click();
  await page.keyboard.press("End");
  for (let i = 0; i < 8; i++) await page.keyboard.press("Backspace");
  await page.keyboard.type("Waiting");
  await page.keyboard.press("Enter");
  await expect.poll(() => cell(1, 0)).toBe("Waiting");
  await expect(said).toHaveCount(0);
});

test("a text box takes the typing at once, however slow the server, and grows with it", async ({ page }) => {
  // The answer to the first save comes late.
  await page.routeWebSocket(/\/ws/, (ws) => {
    const srv = ws.connectToServer();
    ws.onMessage((m) => srv.send(m));
    srv.onMessage((m) => { if (String(m).includes("\"kind\":\"text\"")) setTimeout(() => ws.send(m), 800); else ws.send(m); });
  });
  const { ws, cell } = await book(page, "Text box", [["1"]]);
  await goToCell(page, "C3");
  await menuCommand(page, "Insert", /^Text box$/);
  const words = "Prices rise in March. Check the numbers with Ada before you send this to the shops, and keep a copy of the old list.";
  await page.keyboard.type(words);
  const field = page.getByLabel("Text of the shape");
  await expect(field).toHaveValue(words);
  expect(await field.evaluate((x) => x.scrollHeight - x.clientHeight)).toBeLessThanOrEqual(1);
  await page.keyboard.press("Escape");
  await expect.poll(async () => { const [s] = await ws.call("sheet_shapes", { sheet: 0 }); return [s?.text, s?.height > 80]; }).toEqual([words, true]);
  const text = page.locator(".sheet-shape-text");
  expect(await text.evaluate((x) => x.scrollHeight - x.clientHeight)).toBeLessThanOrEqual(1);
  expect(await cell(2, 2)).toBe("");
});

test("one shape is not offered what needs several, and its outline is chosen from drawn lines", async ({ page }) => {
  const { ws } = await book(page, "Outline", [["1"]]);
  await menuCommand(page, "Insert", /^Rectangle$/);
  const tools = page.getByRole("toolbar", { name: "Shape tools" });
  await tools.getByRole("button", { name: "Thick outline" }).click();
  await expect.poll(async () => (await ws.call("sheet_shapes", { sheet: 0 }))[0]?.thick).toBe(4);
  await tools.getByRole("button", { name: "Arrange" }).click();
  await expect(page.getByRole("menuitem", { name: "Bring to front" })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: /^Group|^Align|^Distribute/ })).toHaveCount(0);
});

test("sparklines start from the empty cell beside the numbers; sort and filter say what the column holds", async ({ page }) => {
  await book(page, "Words", [["City", "Q1", "Q2"], ["Bath", "12", "13"], ["Leeds", "8", "7"]]);
  await goToCell(page, "D2");
  await menuCommand(page, "Insert", /^Sparkline/);
  const d = page.getByRole("dialog", { name: "Insert sparklines" });
  await expect(d.getByRole("textbox", { name: "Data range" })).toHaveValue("B2:C2");
  await expect(d.getByRole("textbox", { name: "Place result in" })).toHaveValue("D2");
  await page.keyboard.press("Escape");
  await goToCell(page, "B1");
  await menuCommand(page, "Data", /^Sort…/);
  const sort = page.getByRole("dialog", { name: "Sort" });
  await expect(sort.getByRole("combobox", { name: "Order of level 1" })).toHaveText(/Smallest to largest/);
  await sort.getByRole("combobox", { name: "Column of level 1" }).click();
  await page.getByRole("option", { name: "City" }).click();
  await expect(sort.getByRole("combobox", { name: "Order of level 1" })).toHaveText(/A to Z/);
  await page.keyboard.press("Escape");
  await goToCell(page, "B1");
  await page.keyboard.press("ControlOrMeta+Shift+l");
  const filter = page.getByRole("dialog", { name: "Filter Q1" });
  await expect(filter.getByRole("button", { name: "Smallest to largest" })).toBeVisible();
});
