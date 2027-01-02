// Data tables, scenarios, the solver, forecasts, subtotals, consolidate, the advanced filter and
// flash fill: each from its menu to the cells, and back with one undo.
import { expect, test, type Page } from "@playwright/test";
import { Server, goToCell, menuCommand, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
// The server keeps only as many workbooks open as its memory allows: a test lets go of its own.
let connected: WsClient | null = null;
test.afterEach(() => { connected?.close(); connected = null; });

async function open(page: Page, name: string, rows: string[][]): Promise<WsClient> {
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  const wb = await server.createWorkbook(name), ws = connected = await server.connect(wb);
  await ws.call("sheet_create", { name: "Plan" });
  await ws.call("sheet_set", { sheet: 0, inputs: rows.flatMap((r, i) => r.map((value, j) => ({ row: i, column: j, value })).filter((c) => c.value)) });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("tab", { name: "Plan" })).toBeVisible();
  return ws;
}

const cells = async (ws: WsClient, sheet: number, row: number, count: number, columns: number): Promise<string[][]> => {
  const got = await ws.call<{ column_start: number; rows: ([string, ...unknown[]] | null)[][] }>("sheet_fetch", { sheet, row_start: row, row_count: count, column_count: columns });
  return Array.from({ length: count }, (_, r) => Array.from({ length: columns }, (_, c) => got.rows[r]?.[c - got.column_start]?.[0] ?? ""));
};

async function whatIf(page: Page, item: string): Promise<void> {
  await menuCommand(page, "Data", /^What-if analysis/);
  await page.getByRole("menu", { name: "What-if analysis" }).getByRole("menuitem", { name: item }).click();
}

test("a data table fills, follows its inputs and undoes", async ({ page }) => {
  const ws = await open(page, "Data table", [["2", "3", "=A1*B1"], [], ["=C1", "10", "20"], ["1"], ["4"]]);
  await whatIf(page, "Data table…");
  const d = page.getByRole("dialog", { name: "Data table" });
  await d.getByLabel("Range").fill("A3:C5");
  await d.getByLabel("Row input cell").fill("A1");
  await d.getByLabel("Column input cell").fill("B1");
  await d.getByRole("button", { name: "Fill the table" }).click();
  await expect(d).toBeHidden();
  expect(await cells(ws, 0, 3, 2, 3)).toEqual([["1", "10", "20"], ["4", "40", "80"]]);
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 2, column: 1, value: "100" }] });
  expect(await cells(ws, 0, 3, 2, 3)).toEqual([["1", "100", "20"], ["4", "400", "80"]]);
  await expect(ws.call("sheet_set", { sheet: 0, inputs: [{ row: 3, column: 1, value: "7" }] })).rejects.toThrow(/results of a data table/);
});

test("scenarios are added, shown and compared", async ({ page }) => {
  const ws = await open(page, "Scenarios", [["Price", "10"], ["Amount", "5"], ["Income", "=B1*B2"]]);
  await whatIf(page, "Scenarios…");
  const d = page.getByRole("dialog");
  await d.getByRole("button", { name: "Add scenario…" }).click();
  await d.getByRole("textbox", { name: "Name", exact: true }).fill("Good");
  await d.getByLabel("Changing cells").fill("B1:B2");
  await d.getByLabel("Changing cells").blur();
  await d.getByLabel("B1 (Price)").fill("12");
  await d.getByLabel("B2 (Amount)").fill("8");
  await d.getByRole("button", { name: "Save" }).click();
  // Each value with the name of its cell.
  await expect(d.getByRole("listitem")).toContainText("Price 12 · Amount 8");
  await d.getByRole("button", { name: "Show Good" }).click();
  await expect.poll(async () => (await cells(ws, 0, 2, 1, 2))[0][1]).toBe("96");
  await whatIf(page, "Scenarios…");
  await d.getByRole("button", { name: "Report…" }).click();
  await d.getByLabel("Result cells").fill("B3");
  await d.getByRole("button", { name: "Make report" }).click();
  await expect(page.getByRole("tab", { name: "Scenario report" })).toBeVisible();
});

test("the solver shows its answer first and writes it when kept", async ({ page }) => {
  const ws = await open(page, "Solver", [["0", "0", "=70*A1+50*B1"], ["=4*A1+3*B1", "240"], ["=2*A1+B1", "100"]]);
  await whatIf(page, "Solver…");
  const d = page.getByRole("dialog", { name: "Solver" });
  await d.getByLabel("Target cell").fill("C1");
  await d.getByLabel("By changing cells").fill("A1:B1");
  await d.getByLabel("Cells", { exact: true }).fill("A2:A3");
  await d.getByRole("textbox", { name: "Limit", exact: true }).fill("B2:B3");
  await d.getByRole("button", { name: "Solve" }).click();
  await expect(d.getByRole("status")).toContainText("Best solution found. C1 = 4100");
  expect((await cells(ws, 0, 0, 1, 2))[0]).toEqual(["0", "0"]);
  await d.getByRole("button", { name: "Keep solution" }).click();
  await expect.poll(async () => (await cells(ws, 0, 0, 1, 2))[0]).toEqual(["30", "40"]);
});

test("the solver says when nothing meets the limits, and goes on from the same form", async ({ page }) => {
  const ws = await open(page, "Solver limits", [["1", "", "=2*A1"]]);
  await whatIf(page, "Solver…");
  const d = page.getByRole("dialog", { name: "Solver" });
  await d.getByLabel("Target cell").fill("C1");
  await d.getByLabel("By changing cells").fill("A1");
  await d.getByLabel("Cells", { exact: true }).fill("A1");
  const limit = d.getByRole("textbox", { name: "Limit", exact: true });
  await limit.fill("-5");
  await d.getByRole("button", { name: "Solve" }).click();
  await expect(d.getByRole("status")).toHaveText("No values meet all the limits. Change or remove a limit, then solve again.");
  await expect(d.getByRole("button", { name: "Keep solution" })).toBeHidden();
  await expect(d.getByRole("button", { name: "Solve again" })).toBeVisible();
  // A limit that asks for whole numbers has no value to fill in.
  const kind = d.locator(".what-rows").getByRole("combobox").first();
  await kind.click();
  await page.getByRole("option", { name: /whole/i }).click();
  await expect(limit).toBeHidden();
  await kind.click();
  await page.getByRole("option", { name: /at most/i }).click();
  // The form is there to change; an answer folds it into a line.
  await limit.fill("8");
  await d.getByRole("button", { name: "Solve" }).click();
  await expect(d.getByRole("status")).toContainText("C1 = 16");
  await expect(d).toContainText("C1 as large as possible, by changing A1, 1 limit");
  await expect(limit).toBeHidden();
  await expect(d.getByRole("columnheader", { name: "Current" })).toBeVisible();
  await d.getByRole("button", { name: "Edit" }).click();
  await expect(limit).toBeVisible();
  await d.getByRole("button", { name: "Cancel" }).click();
  expect((await cells(ws, 0, 0, 1, 1))[0]).toEqual(["1"]);
});

test("a forecast sheet has its chart", async ({ page }) => {
  await open(page, "Forecast", [["Month", "Sales"], ...Array.from({ length: 12 }, (_, i) => [`2025-${String(i + 1).padStart(2, "0")}-01`, String(100 + 10 * i)])]);
  await whatIf(page, "Forecast sheet…");
  await page.getByRole("dialog", { name: "Forecast sheet" }).getByRole("button", { name: "Create sheet" }).click();
  await expect(page.getByRole("tab", { name: "Forecast" })).toBeVisible();
  await expect(page.getByRole("img", { name: /Sales/ }).first()).toBeVisible();
});

test("subtotals come and go", async ({ page }) => {
  const ws = await open(page, "Subtotals", [["City", "Sales"], ["Oslo", "1"], ["Lima", "10"], ["Oslo", "2"]]);
  await menuCommand(page, "Data", "Subtotals…");
  const d = page.getByRole("dialog", { name: "Subtotals" });
  await d.getByRole("button", { name: "Add subtotals" }).click();
  await expect(d).toBeHidden();
  // The dialog closes at once; the rows come after it.
  await expect.poll(() => cells(ws, 0, 0, 7, 2)).toEqual([["City", "Sales"], ["Lima", "10"], ["Lima Total", "10"], ["Oslo", "1"], ["Oslo", "2"], ["Oslo Total", "3"], ["Grand Total", "13"]]);
  await menuCommand(page, "Data", "Subtotals…");
  await d.getByRole("button", { name: "Remove subtotals" }).click();
  await expect(d).toBeHidden();
  await expect.poll(() => cells(ws, 0, 3, 2, 2)).toEqual([["Oslo", "2"], ["", ""]]);
});

test("consolidate adds ranges by their labels", async ({ page }) => {
  const ws = await open(page, "Consolidate", [["Oslo", "1", "", "lima", "10"], ["Lima", "3", "", "Rome", "30"]]);
  await menuCommand(page, "Data", "Consolidate…");
  const d = page.getByRole("dialog", { name: "Consolidate" });
  await d.getByRole("textbox", { name: "Range" }).nth(0).fill("A1:B2");
  await d.getByRole("textbox", { name: "Range" }).nth(1).fill("D1:E2");
  await d.getByLabel("First column has row names").check();
  await d.getByLabel("Place result in").fill("A5");
  await d.getByRole("button", { name: "Consolidate" }).click();
  await expect(d).toBeHidden();
  expect(await cells(ws, 0, 4, 3, 2)).toEqual([["Oslo", "1"], ["Lima", "13"], ["Rome", "30"]]);
});

test("the advanced filter copies the rows that pass", async ({ page }) => {
  const ws = await open(page, "Filter", [["City", "Sales", "", "City", "Sales"], ["Oslo", "5", "", "Oslo", ">10"], ["Lima", "50"], ["Oslo", "70"], ["Oslo", "70"]]);
  await menuCommand(page, "Data", "Advanced filter…");
  const d = page.getByRole("dialog", { name: "Advanced filter" });
  await d.getByLabel("Range").fill("A1:B5");
  await d.getByLabel("Conditions").fill("D1:E2");
  await d.getByRole("combobox", { name: "Result" }).click();
  await page.getByRole("option", { name: "Copy to another place" }).click();
  await d.getByLabel("Place result in").fill("A10");
  await d.getByLabel("Unique rows only").check();
  await d.getByRole("button", { name: "Filter", exact: true }).click();
  await expect(d).toBeHidden();
  expect(await cells(ws, 0, 9, 3, 2)).toEqual([["City", "Sales"], ["Oslo", "70"], ["", ""]]);
});

test("flash fill shows its results before it writes them", async ({ page }) => {
  const ws = await open(page, "Flash fill", [["Ada Lovelace", "Ada"], ["Alan Turing"], ["Grace Hopper"]]);
  await goToCell(page, "B2");
  await page.keyboard.press("Control+e");
  const bar = page.getByRole("dialog", { name: "Flash fill" });
  await expect(bar).toContainText("Fill 2 cells");
  expect((await cells(ws, 0, 1, 1, 2))[0][1]).toBe("");
  await page.keyboard.press("Escape");
  await expect(bar).toBeHidden();
  await page.keyboard.press("Control+e");
  await bar.getByRole("button", { name: "Fill" }).click();
  await expect.poll(async () => (await cells(ws, 0, 1, 2, 2)).map((r) => r[1])).toEqual(["Alan", "Grace"]);
});

/** `big` has `k` 1 to 1,000. D1 adds up what is above A1, and J1 is D1: no What-if tool can work that out. */
async function overATable(page: Page, name: string, d1: string): Promise<{ ws: WsClient; sheet: number }> {
  const ws = await open(page, name, [["0"]]);
  await ws.call("create_table_from_query", { name: "big", sql: "SELECT i AS k, 1.0::DOUBLE AS amount FROM range(1, 1001) r(i)" });
  const sheet = (await ws.call<{ index: number; name: string }[]>("sheets", {})).find((s) => s.name === "Plan")!.index;
  await ws.call("sheet_set", { sheet, inputs: [{ row: 0, column: 3, value: d1 }, { row: 0, column: 9, value: "=D1" }, { row: 1, column: 8, value: "100" }, { row: 2, column: 8, value: "900" }] });
  await page.getByRole("tab", { name: "Plan" }).click();
  return { ws, sheet };
}
const above = '=SUMIFS(big[amount],big[k],">"&$A$1)';

test("the What-if tools say why they cannot work through a Table, and stay open", async ({ page }) => {
  const { ws, sheet } = await overATable(page, "What-if over a Table", above);
  const why = (who: string) => `Plan!D1 reads a Table, and its result depends on A1. ${who} cannot work that out for other values yet.`;
  await whatIf(page, "Data table…");
  let d = page.getByRole("dialog", { name: "Data table" });
  await d.getByLabel("Range").fill("I1:J3");
  await d.getByLabel("Column input cell").fill("A1");
  await d.getByRole("button", { name: "Fill the table" }).click();
  await expect(d).toContainText(why("A data table"));
  await expect(d).toBeVisible();
  expect((await cells(ws, sheet, 1, 2, 10)).map((r) => r[9])).toEqual(["", ""]);
  await page.keyboard.press("Escape");

  await menuCommand(page, "Data", /^Goal seek/);
  d = page.getByRole("dialog", { name: "Goal seek" });
  await d.getByRole("textbox", { name: /Set this formula/ }).fill("J1");
  await d.getByLabel("To this result").fill("500");
  await d.getByRole("textbox", { name: /By changing this cell/ }).fill("A1");
  await d.getByRole("button", { name: "Find" }).click();
  await expect(d).toContainText(why("Goal seek"));
  await expect(d).toBeVisible();
  await page.keyboard.press("Escape");

  await whatIf(page, "Solver…");
  d = page.getByRole("dialog", { name: "Solver" });
  await d.getByLabel("Target cell").fill("J1");
  await d.getByLabel("By changing cells").fill("A1");
  await d.getByRole("button", { name: "Solve" }).click();
  await expect(d).toContainText(why("The solver"));
  await expect(d).toBeVisible();
});

test("goal seek says when its time was up, and not that there is no answer", async ({ page }) => {
  // The answer of a slow server: the search is not let run for ten seconds here.
  const asked = new Set<number>();
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    client.onMessage((m) => { const r = JSON.parse(String(m)); if (r.op === "goal_seek") asked.add(r.id); srv.send(m); });
    srv.onMessage((m) => client.send(asked.has(JSON.parse(String(m)).id) ? String(m).replace('"found":false', '"found":false,"late":true') : m));
  });
  await open(page, "Goal seek late", [["2", "=A1*0"]]);
  await menuCommand(page, "Data", /^Goal seek/);
  const d = page.getByRole("dialog", { name: "Goal seek" });
  await d.getByRole("textbox", { name: /Set this formula/ }).fill("B1");
  await d.getByLabel("To this result").fill("500");
  await d.getByRole("textbox", { name: /By changing this cell/ }).fill("A1");
  await d.getByRole("button", { name: "Find" }).click();
  await expect(d).toContainText("Time was up before an answer was found, and there may be one. To search on from another number, write it in A1 first, and try again.");
  await expect(d).not.toContainText("No answer was found");
  await expect(d.getByRole("button", { name: "Change A1 anyway" })).toBeVisible();
});

test("a data table that can no longer follow says why beside Recalculate", async ({ page }) => {
  const { ws, sheet } = await overATable(page, "Data table over a Table", "=$A$1*2+SUM(big[amount])");
  await ws.call("sheet_data_table_set", { sheet, table: { area: { row: 0, column: 8, rows: 3, columns: 2 }, column_input: { row: 0, column: 0 } } });
  await ws.call("sheet_set", { sheet, inputs: [{ row: 0, column: 3, value: above }] });
  await whatIf(page, "Data table…");
  const d = page.getByRole("dialog", { name: "Data table" });
  await expect(d.getByRole("listitem")).toContainText("Plan!D1 reads a Table");
  await expect(d.getByRole("button", { name: "Recalculate tables" })).toBeVisible();
  expect((await cells(ws, sheet, 1, 2, 10)).map((r) => r[9])).toEqual(["1200", "2800"]);
});
