// Faults that a third review found in 0.6.0: what is typed and refused was lost, or went to another
// sheet, when a sheet was opened with the pointer; and small faults of the keyboard and of what a
// screen reader is told.

import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { Server, choose, getFile, goToCell, menuCommand, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
const connected: { close(): void }[] = [];
test.afterEach(() => { for (const ws of connected.splice(0)) ws.close(); });

async function setUp(page: Page, name: string, fill: (ws: WsClient) => Promise<unknown>): Promise<WsClient> {
  const wb = await server.createWorkbook(name), ws = await server.connect(wb);
  connected.push(ws);
  await fill(ws);
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText(/^[A-Z]+\d+$/);
  return ws;
}
const sheets = (...names: string[]) => async (ws: WsClient) => { for (const name of names) await ws.call("sheet_create", { name }); };
const orders = (ws: WsClient) => ws.call("create_table_from_query", { name: "orders", sql: "SELECT i::INTEGER AS id, CASE WHEN i % 2 = 0 THEN 'North' ELSE 'South' END AS region, i * 1.5 AS amount FROM range(1, 13) r(i) ORDER BY i" });

const tab = (page: Page, name: string) => page.getByRole("tab", { name, exact: true });
const grid = (page: Page, name: string) => page.getByRole("grid", { name: `Sheet ${name}` });
const bar = (page: Page) => page.locator(".formula-input");
const at = (page: Page) => page.locator(".cell-ref");
const editor = (page: Page) => page.locator(".grid-editor");
const cell = async (ws: WsClient, sheet: number, row: number, column: number) =>
  (await ws.call("sheet_fetch", { sheet, row_start: row, row_count: 1, column_count: 8 })).rows[0]?.[column]?.[0] ?? null;

const problem = (page: Page) => page.locator(".formula-problem");
const FORMULA = /Not saved: rows of a table hold values\./i, VALUE = /Not saved: .*"abc" is not one/;
/** Two tables, each with a sheet of its own, and an ordinary sheet: the same cells exist in all. */
const twoTables = async (ws: WsClient) => {
  await orders(ws);
  await sheets("Calc")(ws);
  await ws.call("create_table_from_query", { name: "stock", sql: "SELECT i::INTEGER AS id, 'x' AS name, i * 2.5 AS price FROM range(1, 13) r(i) ORDER BY i" });
};
/** Every text that was ever put in a message, or in what is read out at once. */
const hear = (page: Page) => page.evaluate(() => {
  const heard: string[] = (window as unknown as { heard: string[] }).heard = [];
  new MutationObserver(() => { for (const n of document.querySelectorAll(".toast")) if (heard[heard.length - 1] !== n.textContent) heard.push(n.textContent!); }).observe(document.body, { childList: true, characterData: true, subtree: true });
});
const heard = (page: Page) => page.evaluate(() => (window as unknown as { heard: string[] }).heard);

/** The person is where they were: the text is there to be corrected, with the reason. */
async function kept(page: Page, sheet: string, address: string, text: string, why: RegExp, field = editor(page)) {
  await expect(problem(page)).toContainText(why);
  await expect(tab(page, sheet)).toHaveAttribute("aria-selected", "true");
  await expect(at(page)).toHaveText(address);
  await expect(field).toHaveValue(text);
  await expect(field).toBeFocused();
  await expect(field).toHaveAttribute("aria-invalid", "true");
  await expect(field).toHaveAccessibleDescription(why);
  expect((await heard(page)).filter((t) => /someone else|Overwrite/i.test(t))).toEqual([]);
}

/** The server refused it once the other sheet was open: that is said with its place, and `Correct` leads back to it. */
async function saidAndKept(page: Page, sheet: string, open: string, address: string, text: string, why: RegExp, field = editor(page)) {
  await expect(tab(page, open)).toHaveAttribute("aria-selected", "true");
  const note = page.getByRole("alert").filter({ hasText: `${sheet}!${address}` });
  await expect(note).toContainText(`${sheet}!${address}, “${text}”. Not saved:`);
  await note.getByRole("button", { name: `Correct ${sheet}!${address}` }).click();
  await kept(page, sheet, address, text, why, field);
  await expect(note).toBeHidden();
}

/** The ways to another sheet with the pointer. */
const WAYS: [string, (page: Page, name: string) => Promise<void>][] = [
  ["its tab", async (page, name) => { await tab(page, name).click(); }],
  ["the list of sheets", async (page, name) => {
    await page.getByRole("button", { name: "All sheets" }).click();
    // The list closes when the entry is refused already as it opens; it is not in the way then.
    const row = page.getByRole("dialog", { name: "All sheets" }).getByText(name, { exact: true });
    if (await row.isVisible()) await row.click();
  }],
  ["the menu of its tab", async (page, name) => {
    await tab(page, name).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Lock cells…" }).click();
  }],
];

for (const [way, go] of WAYS) {
  test(`a formula typed in a row of a table is kept when another sheet is asked for by ${way}`, async ({ page }) => {
    const ws = await setUp(page, "Formula and tab", twoTables);
    await hear(page);
    for (const other of ["stock", "Calc"]) {
      await goToCell(page, "C4");
      await page.keyboard.type("=SUM(1,2)");
      await go(page, other);
      await kept(page, "orders", "C4", "=SUM(1,2)", FORMULA);
      // Nor does it go to the same cell of the sheet that was asked for.
      expect(await cell(ws, 1, 3, 2)).toBeNull();
      await page.keyboard.press("Escape");
      await expect(problem(page)).toBeHidden();
      await expect(bar(page)).toHaveValue("4.5");
    }
    // With nothing refused the sheet opens.
    await go(page, "Calc");
    await expect(tab(page, "Calc")).toHaveAttribute("aria-selected", "true");
  });

  test(`a value that a table refuses is kept when another sheet is asked for by ${way}`, async ({ page }) => {
    await setUp(page, "Value and tab", twoTables);
    await hear(page);
    await goToCell(page, "A4");
    // The person has seen what they replace: the page does not ask.
    await expect(bar(page)).toHaveValue("3");
    await page.keyboard.type("abc");
    await go(page, "Calc");
    await saidAndKept(page, "orders", "Calc", "A4", "abc", VALUE);
  });

  test(`what is typed in a cell or in the bar is saved when another sheet is opened by ${way}`, async ({ page }) => {
    const ws = await setUp(page, "Saved and tab", twoTables);
    await hear(page);
    const csv = () => server.exportCsv(new URL(page.url()).pathname.split("/")[2], { table: "orders" });
    await goToCell(page, "A4");
    // The person has seen what they replace: the page does not ask.
    await expect(bar(page)).toHaveValue("3");
    await page.keyboard.type("77");
    await go(page, "Calc");
    await expect(grid(page, "Calc")).toBeVisible();
    await expect.poll(csv).toContain("77,South");
    expect(await cell(ws, 1, 3, 0)).toBeNull();

    await tab(page, "orders").click();
    await expect(grid(page, "orders")).toBeFocused();
    await goToCell(page, "A5");
    await bar(page).fill("88");
    await go(page, "Calc");
    await expect(grid(page, "Calc")).toBeVisible();
    await expect.poll(csv).toContain("88,North");
    expect(await heard(page)).toEqual([]);
  });
}

test("what is refused in the formula bar is kept there when another tab is clicked", async ({ page }) => {
  await setUp(page, "Bar and tab", twoTables);
  await hear(page);
  await goToCell(page, "C4");
  await bar(page).fill("=SUM(1,2)");
  await tab(page, "stock").click();
  await kept(page, "orders", "C4", "=SUM(1,2)", FORMULA, bar(page));
  // Again, now that it stands there refused.
  await tab(page, "Calc").click();
  await kept(page, "orders", "C4", "=SUM(1,2)", FORMULA, bar(page));
  await page.keyboard.press("Escape");
  await expect(bar(page)).toHaveValue("4.5");
  await goToCell(page, "A4");
  await bar(page).fill("abc");
  await tab(page, "stock").click();
  await saidAndKept(page, "orders", "stock", "A4", "abc", VALUE, bar(page));
});

test("a reason after a colon begins with a small letter", async ({ page }) => {
  await setUp(page, "Small letter", orders);
  await goToCell(page, "C4");
  await page.keyboard.type("=SUM(1,2)");
  await page.keyboard.press("Enter");
  await expect(problem(page)).toHaveText("Not saved: rows of a table hold values. Use Add column to work out one for every row. Correct it, or press Escape to discard it.");
});

test("a refused entry is corrected or given up, and then the tab opens", async ({ page }) => {
  await setUp(page, "Corrected", twoTables);
  await hear(page);
  await goToCell(page, "C4");
  await page.keyboard.type("=SUM(1,2)");
  await tab(page, "Calc").click();
  await kept(page, "orders", "C4", "=SUM(1,2)", FORMULA);
  await tab(page, "Calc").dblclick();
  await kept(page, "orders", "C4", "=SUM(1,2)", FORMULA);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await editor(page).fill("9");
  await tab(page, "Calc").click();
  await expect(grid(page, "Calc")).toBeFocused();
  await tab(page, "orders").click();
  await goToCell(page, "C4");
  await expect(bar(page)).toHaveValue("9.0");
});

test("the formula bar speaks of the next cell while the last entry is still being saved", async ({ page }) => {
  const wb = await server.createWorkbook("Fast typist"), ws = await server.connect(wb);
  connected.push(ws);
  await sheets("One")(ws);
  let hold = false;
  const held: (() => void)[] = [];
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    client.onMessage((m) => srv.send(m));
    srv.onMessage((m) => { if (hold) held.push(() => client.send(m)); else client.send(m); });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(at(page)).toHaveText("A1");
  const next = [["B1", () => page.keyboard.press("Tab")], ["A1", () => page.keyboard.press("Shift+Tab")], ["B3", () => page.getByRole("grid", { name: "Sheet One" }).click({ position: { x: 200, y: 80 } })]] as const;
  for (const [i, [to, leave]] of next.entries()) {
    await bar(page).click();
    await bar(page).press("ControlOrMeta+a");
    await page.keyboard.type(`first ${i}`);
    hold = true;
    await leave();
    await expect(at(page)).toHaveText(to);
    // The answer has not come: what is typed next begins with what is in that cell, not with the last text.
    await bar(page).click();
    expect(await bar(page).inputValue()).not.toContain(`first ${i}`);
    await page.keyboard.press("Escape");
    hold = false;
    for (const send of held.splice(0)) send();
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  }
  expect([await cell(ws, 0, 0, 0), await cell(ws, 0, 0, 1)]).toEqual(["first 2", "first 1"]);
});

test("another sheet opens at once when the answer to an entry does not come", async ({ page }) => {
  const wb = await server.createWorkbook("Slow answer"), ws = await server.connect(wb);
  connected.push(ws);
  await twoTables(ws);
  let hold = false;
  const held: (() => void)[] = [];
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    client.onMessage((m) => srv.send(m));
    srv.onMessage((m) => { if (hold) held.push(() => client.send(m)); else client.send(m); });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(at(page)).toHaveText(/^[A-Z]+\d+$/);
  await hear(page);
  await goToCell(page, "A4");
  // The person has seen what they replace: the page does not ask.
  await expect(bar(page)).toHaveValue("3");
  await page.keyboard.type("abc");
  hold = true;
  await tab(page, "Calc").click();
  await expect(grid(page, "Calc")).toBeFocused();
  // The person writes here by now.
  await page.keyboard.type("here");
  hold = false;
  for (const send of held.splice(0)) send();
  // It was refused after all: that is said with its place and its text, and nobody is taken away.
  const note = page.getByRole("alert").filter({ hasText: "orders!A4" });
  await expect(note).toContainText(/orders!A4, “abc”\. Not saved: .*"abc" is not one/);
  await page.keyboard.type(" too");
  await expect(editor(page)).toHaveValue("here too");
  await page.keyboard.press("Enter");
  await expect.poll(() => cell(ws, 1, 0, 0)).toBe("here too");
  await note.getByRole("button", { name: "Correct orders!A4" }).click();
  await kept(page, "orders", "A4", "abc", VALUE);
  await expect(note).toBeHidden();
  await editor(page).fill("5");
  await page.keyboard.press("Enter");
  await expect.poll(() => server.exportCsv(wb, { table: "orders" })).toContain("5,");
});

/** Answers of the server that come `ms` later, as over a slow line. */
async function slowLine(page: Page, ms: number): Promise<{ on: boolean; until?: Promise<void> }> {
  const line: { on: boolean; until?: Promise<void> } = { on: false };
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    let last = Promise.resolve();
    client.onMessage((m) => srv.send(m));
    srv.onMessage((m) => {
      const wait = line.until ?? (line.on ? new Promise((r) => setTimeout(r, ms)) : null);
      last = last.then(async () => { await wait; client.send(m); });
    });
  });
  return line;
}

/** Ways to another sheet that is there. A new one: see entries.spec.ts. */
const LEAVE: [string, (page: Page) => Promise<void>][] = [
  ["its tab", (page) => tab(page, "Other").click()],
  ["the list of sheets", async (page) => {
    await page.getByRole("button", { name: "All sheets" }).click();
    await page.getByRole("dialog", { name: "All sheets" }).getByText("Other", { exact: true }).click();
  }],
  ["the arrows between the tabs", async (page) => {
    await tab(page, "Calc").focus();
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("Enter");
  }],
];

const open = (page: Page) => page.locator('.tab[aria-selected="true"] .tab-name');

for (const ms of [0, 300, 3000]) for (const [way, go] of LEAVE) for (const field of ["cell", "bar"]) {
  test(`what is typed after ${way} is for that sheet, while the ${field} is saved ${ms} ms later`, async ({ page }) => {
    const wb = await server.createWorkbook("Slow line"), ws = await server.connect(wb);
    connected.push(ws);
    await sheets("Calc", "Other")(ws);
    const line = await slowLine(page, ms);
    await page.goto(`${server.url}/w/${wb}`);
    await expect(at(page)).toHaveText("A1");
    for (const [i, pause] of [0, 50, 200].entries()) {
      await tab(page, "Calc").click();
      await expect(open(page)).toHaveText("Calc");
      await goToCell(page, `B${i + 2}`);
      await expect(at(page)).toHaveText(`B${i + 2}`);
      if (field === "bar") await bar(page).click();
      await page.keyboard.type(`first ${i}`);
      line.on = true;
      await go(page);
      await page.waitForTimeout(pause);
      await page.keyboard.type(`second ${i}`);
      await page.keyboard.press("Enter");
      await expect(open(page)).toHaveText("Other");
      line.on = false;
      await expect.poll(() => Promise.all([0, 1, 2].map((r) => cell(ws, 1, r, 0)))).toContain(`second ${i}`);
      expect(await cell(ws, 0, i + 1, 1)).toBe(`first ${i}`);
    }
    await expect(page.locator(".toast-error")).toHaveCount(0);
  });
}

test("an entry that somebody else was faster with is said with its place, and is not lost", async ({ page }) => {
  const wb = await server.createWorkbook("Two people"), ws = await server.connect(wb);
  connected.push(ws);
  await sheets("Calc", "Other")(ws);
  const line = await slowLine(page, 1000);
  await page.goto(`${server.url}/w/${wb}`);
  await expect(at(page)).toHaveText("A1");
  await goToCell(page, "B2");
  await page.keyboard.type("mine");
  line.on = true;
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 1, column: 1, value: "theirs" }] });
  await tab(page, "Other").click();
  await page.keyboard.type("second");
  const note = page.getByRole("alert").filter({ hasText: "Calc!B2" });
  await expect(note).toContainText("Calc!B2, “mine”. Not saved:");
  await expect(editor(page)).toHaveValue("second");
  await expect(open(page)).toHaveText("Other");
  await page.keyboard.press("Enter");
  line.on = false;
  await expect.poll(() => cell(ws, 1, 0, 0)).toBe("second");
  expect(await cell(ws, 0, 1, 1)).toBe("theirs");
  await note.getByRole("button", { name: "Correct Calc!B2" }).click();
  await expect(open(page)).toHaveText("Calc");
  await expect(editor(page)).toHaveValue("mine");
  await page.keyboard.press("Enter");
  await expect.poll(() => cell(ws, 0, 1, 1)).toBe("mine");
});

const refusal = (page: Page) => page.locator(".entry-refused");
/** The selected cell. Its label says what the page has read there, also while something is typed over it. */
const selected = (page: Page) => page.locator("[role=gridcell][aria-selected=true]");
/** Where somebody else can be faster with an entry. `text` is typed there, and `saved` is what the cell has then.
 *  `put`: they enter something there. */
type Place = {
  sheet: string; address: string; text: string; saved?: string; field?: typeof bar;
  put(ws: WsClient, value: string): Promise<unknown>; now(ws: WsClient): Promise<unknown>;
};
const ordersView = async (ws: WsClient) => (await ws.call("open_view", { spec: { table: "orders", sort: [], filters: [] } })).view_id;
const inCells = (sheet: number, column: number): Pick<Place, "put" | "now"> => ({
  put: (ws, value) => ws.call("sheet_set", { sheet, inputs: [{ row: 1, column, value }] }), now: (ws) => cell(ws, sheet, 1, column),
});
const PLACES: Record<string, Place> = {
  "a cell": { sheet: "Calc", address: "B2", text: "mine", ...inCells(0, 1) },
  "the formula bar": { sheet: "Calc", address: "B2", text: "mine", field: bar, ...inCells(0, 1) },
  "a record of a table": {
    sheet: "orders", address: "B2", text: "mine",
    put: async (ws, value) => ws.call("edit", { view_id: await ordersView(ws), edits: [{ row: 0, column: "region", value }] }),
    now: async (ws) => (await ws.call("fetch", { view_id: await ordersView(ws), row_start: 0, row_count: 1, column_start: 1, column_count: 1 })).rows[0][0],
  },
  "a formula beside a table": { sheet: "orders", address: "D2", text: "=[@amount]*2", saved: "3", ...inCells(2, 3) },
};

/** The text is typed there, and somebody else is faster with `theirs`. The note says so once the person is on another sheet. */
async function beaten(page: Page, ws: WsClient, { sheet, address, text, field, put, now }: Place, theirs: string) {
  await tab(page, sheet).click();
  await goToCell(page, address);
  // It was read: what it has is what the entry is checked against.
  await expect(selected(page)).toHaveAttribute("aria-label", new RegExp(`^${address}[,:](?!.*loading)`));
  if (field) await field(page).fill(text); else await page.keyboard.type(text);
  await put(ws, theirs);
  await tab(page, "Other").click();
  await expect(refusal(page)).toContainText(`${sheet}!${address}, “${text}”.`);
  expect(await now(ws)).toBe(theirs);
}
/** They take it from the note. */
async function correct(page: Page, { sheet, address, text, field = editor }: Place) {
  await refusal(page).getByRole("button", { name: `Correct ${sheet}!${address}` }).click();
  await expect(open(page)).toHaveText(sheet);
  await expect(field(page)).toHaveValue(text);
}

for (const [where, place] of Object.entries(PLACES)) {
  const { text, saved = text, put, now } = place, fill = async (ws: WsClient) => { await sheets("Calc", "Other")(ws); await orders(ws); };

  test(`Correct and Enter replace what the note told of, but a third value only after a question (${where})`, async ({ page }) => {
    const ws = await setUp(page, "Three values", fill);
    await beaten(page, ws, place, "theirs");
    await correct(page, place);
    await put(ws, "third");
    // The page has read it. The entry lies over it.
    await expect(selected(page)).toHaveAttribute("aria-label", /: third$/);
    await page.keyboard.press("Enter");
    await expect(page.locator(".toast-error")).toContainText("omeone else changed");
    expect(await now(ws)).toBe("third");
    // Once more, and nobody is faster after the note: that was the question, and Enter is the answer.
    await beaten(page, ws, place, "fourth");
    await correct(page, place);
    await expect(selected(page)).toHaveAttribute("aria-label", /: fourth$/);
    await page.keyboard.press("Enter");
    await expect.poll(() => now(ws)).toBe(saved);
    await expect(refusal(page)).toBeHidden();
  });

  test(`Correct and Enter replace it also before the sheet is read again (${where})`, async ({ page }) => {
    const line = await slowLine(page, 0), ws = await setUp(page, "At once", fill);
    await beaten(page, ws, place, "theirs");
    let read = () => {};
    line.until = new Promise((ok) => { read = ok; });
    await correct(page, place);
    await page.keyboard.press("Enter");
    line.until = undefined;
    read();
    await expect.poll(() => now(ws)).toBe(saved);
    await expect(refusal(page)).toBeHidden();
    await expect(page.locator(".toast-error")).toHaveCount(0);
  });
}

test("a press of the pointer on the sheet just opened leaves the keys before it in their cell", async ({ page }) => {
  const wb = await server.createWorkbook("Quick hand"), ws = await server.connect(wb);
  connected.push(ws);
  await sheets("Calc", "Other")(ws);
  const line = await slowLine(page, 1000);
  await page.goto(`${server.url}/w/${wb}`);
  await expect(at(page)).toHaveText("A1");
  await goToCell(page, "B2");
  await page.keyboard.type("first");
  line.on = true;
  await tab(page, "Other").click();
  await page.keyboard.type("second");
  await page.locator(".grid-scroller").click({ position: { x: 200, y: 160 } });
  await page.keyboard.type("third");
  await page.keyboard.press("Enter");
  line.on = false;
  await expect.poll(async () => (await Promise.all([0, 1, 2, 3, 4, 5, 6, 7].map((r) => cell(ws, 1, r, 1)))).filter(Boolean)).toEqual(["third"]);
  expect([await cell(ws, 1, 0, 0), await cell(ws, 0, 1, 1)]).toEqual(["second", "first"]);
});

test("the list of workbooks opens once a formula is saved, and not over one that is refused", async ({ page }) => {
  const wb = await server.createWorkbook("Left"), ws = await server.connect(wb);
  connected.push(ws);
  await sheets("Calc")(ws);
  const line = await slowLine(page, 300);
  await page.goto(`${server.url}/w/${wb}`);
  await expect(at(page)).toHaveText("A1");
  await goToCell(page, "B2");
  await page.keyboard.type("=1+");
  // The formula is sent when the menu opens. It is refused after the list was asked for, however slow that is.
  let answer = () => {};
  line.until = new Promise((r) => { answer = r; });
  await menuCommand(page, "File", "All workbooks");
  line.until = undefined;
  answer();
  await expect(problem(page)).toBeVisible();
  await expect(editor(page)).toHaveValue("=1+");
  expect(page.url()).toContain(`/w/${wb}`);
  line.on = true;
  await editor(page).fill("=1+1");
  await menuCommand(page, "File", "All workbooks");
  await page.keyboard.type("x");
  await page.waitForURL((u) => !u.pathname.startsWith("/w/"));
  expect(await cell(ws, 0, 1, 1)).toBe("2");
});

test("a formula that is refused while the File menu is open is asked about when the list of workbooks is chosen", async ({ page }) => {
  const wb = await server.createWorkbook("Asked"), ws = await server.connect(wb);
  connected.push(ws);
  await sheets("Calc")(ws);
  await page.goto(`${server.url}/w/${wb}`);
  await expect(at(page)).toHaveText("A1");
  await goToCell(page, "B2");
  await page.keyboard.type("=1+");
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "File", exact: true }).click();
  const note = page.getByRole("alert").filter({ hasText: "Calc!B2" });
  await expect(note).toContainText("“=1+”");
  await page.getByRole("menuitem", { name: "All workbooks" }).click();
  const question = page.getByRole("alertdialog", { name: "Leave without this entry?" });
  await expect(question).toContainText("“=1+” in Calc!B2 was not saved");
  await question.getByRole("button", { name: "Cancel" }).click();
  expect(page.url()).toContain(`/w/${wb}`);
  await note.getByRole("button", { name: "Correct Calc!B2" }).click();
  await expect(editor(page)).toHaveValue("=1+");
});

for (const typed of ["=", "=2*", "=SUM("]) {
  test(`the tab of a formula's own sheet leads back to it, and ${typed} goes on`, async ({ page }) => {
    const ws = await setUp(page, "Own tab", async (w) => {
      await sheets("Calc", "Other")(w);
      await w.call("sheet_set", { sheet: 1, inputs: [{ row: 0, column: 0, value: "7" }] });
    });
    await goToCell(page, "B2");
    await page.keyboard.type(typed);
    await tab(page, "Other").click();
    await expect(open(page)).toHaveText("Other");
    await grid(page, "Other").click({ position: { x: 80, y: 35 } });
    await expect(bar(page)).toHaveValue(`${typed}Other!A1`);
    await tab(page, "Calc").click();
    await expect(open(page)).toHaveText("Calc");
    await expect(bar(page)).toBeFocused();
    await page.keyboard.type(typed === "=SUM(" ? ")*10" : "*10");
    await expect(bar(page)).toHaveValue(`${typed}Other!A1${typed === "=SUM(" ? ")" : ""}*10`);
    await page.keyboard.press("Enter");
    await expect.poll(() => cell(ws, 0, 1, 1)).toBe(typed === "=2*" ? "140" : "70");
  });
}

test("a formula left at an open bracket is not saved as an error", async ({ page }) => {
  const ws = await setUp(page, "Open bracket", sheets("Calc", "Other"));
  await goToCell(page, "B2");
  await page.keyboard.type("=SUM(");
  await tab(page, "Other").click();
  await expect(open(page)).toHaveText("Other");
  await page.getByRole("button", { name: "All sheets" }).click();
  await expect(problem(page)).toHaveText(/^Formula not saved: it ends at an open bracket\./);
  await expect(open(page)).toHaveText("Calc");
  await expect(bar(page)).toHaveValue("=SUM(");
  expect(await cell(ws, 0, 1, 1)).toBeNull();
});

test("the active row of the list of sheets and of the command search has a mark that is seen", async ({ page }) => {
  await setUp(page, "Marks", sheets("One", "Two", "Three"));
  const mark = (selector: string) => page.locator(selector).evaluate((n) => {
    const probe = document.createElement("i");
    probe.style.color = "var(--accent)";
    document.body.append(probe);
    const accent = getComputedStyle(probe).color;
    probe.remove();
    return getComputedStyle(n).boxShadow === `${accent} 3px 0px 0px 0px inset`;
  });
  for (const theme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: theme });
    await page.getByRole("button", { name: "All sheets" }).click();
    await page.keyboard.press("ArrowDown");
    await expect(page.locator(".sheet-list-option.highlighted")).toHaveText("Two");
    expect(await mark(".sheet-list-option.highlighted")).toBe(true);
    await page.keyboard.press("Escape");
    await page.keyboard.press("ControlOrMeta+Shift+k");
    await expect(page.locator(".command-item.active")).toHaveCount(1);
    expect(await mark(".command-item.active")).toBe(true);
    await page.keyboard.press("Escape");
  }
});

test("F6 stops at the find bar while it is open", async ({ page }) => {
  await setUp(page, "Find", sheets("One"));
  const find = page.getByRole("searchbox", { name: "Find" });
  await grid(page, "One").focus();
  await page.keyboard.press("ControlOrMeta+f");
  await expect(find).toBeFocused();
  await page.keyboard.press("F6");
  await expect(grid(page, "One")).toBeFocused();
  await page.keyboard.press("Shift+F6");
  await expect(find).toBeFocused();
  await page.keyboard.press("Shift+F6");
  await expect(bar(page)).toBeFocused();
  await page.keyboard.press("F6");
  await expect(find).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(find).toBeHidden();
  await page.keyboard.press("Shift+F6");
  await expect(bar(page)).toBeFocused();
});

test("the arrows stay in the tabs when they leave the sheet of a pivot table", async ({ page }) => {
  await setUp(page, "Pivot tab", async (ws) => {
    await sheets("One")(ws);
    await orders(ws);
    await ws.call("pivot_create", { row: 0, column: 0, spec: { source: { from: "table", table: "orders" }, rows: [{ column: "region" }], columns: [], values: [{ column: "amount", aggregate: "sum" }], filters: [], subtotals: true, total_row: true, total_column: true, slicers: false } });
  });
  const panel = page.getByRole("complementary", { name: "Pivot table fields" });
  for (const [key, to] of [["ArrowLeft", "orders"], ["ArrowRight", "One"]] as const) {
    await tab(page, "Pivot").click();
    await expect(panel).toBeVisible();
    await tab(page, "Pivot").focus();
    await page.keyboard.press(key);
    await expect(grid(page, to)).toBeVisible();
    await expect(panel).toBeHidden();
    await expect(tab(page, to)).toBeFocused();
  }
  // Closed by hand, the panel still gives the focus back to the cells.
  await tab(page, "Pivot").click();
  await panel.getByRole("button", { name: "Close Pivot table fields" }).click();
  await expect(grid(page, "Pivot")).toBeFocused();
});

test("the export question says what it shows, and what another answer changes", async ({ page }) => {
  await setUp(page, "Export", async (ws) => {
    await sheets("One")(ws);
    await ws.call("create_table_from_query", { name: "big", sql: "SELECT i AS a FROM range(1100000) r(i)" });
  });
  await menuCommand(page, "File", "Export");
  await page.getByRole("menuitem", { name: /Excel/ }).first().click();
  const dialog = page.getByRole("dialog"), said = dialog.getByRole("status");
  await expect(dialog).toHaveAccessibleDescription(/rows will not be in the file/);
  await expect(said).toHaveText("");
  await choose(dialog.getByRole("combobox", { name: "Include" }), "Sheets only");
  await expect(dialog.locator(".export-cut")).toBeHidden();
  await expect(dialog).toHaveAccessibleDescription("");
  await expect(said).toHaveText("The tables are left out: big.");
  await choose(dialog.getByRole("combobox", { name: "Include" }), /Sheets and tables/);
  await expect(dialog).toHaveAccessibleDescription(/rows will not be in the file/);
  await expect(said).toContainText("rows will not be in the file.");
});

test("a grid with an open editor holds only what a grid may hold", async ({ page }) => {
  await setUp(page, "Editor roles", twoTables);
  const wrong = async () => (await new AxeBuilder({ page }).include(".grid-wrap").withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`);
  await goToCell(page, "C4");
  await page.keyboard.type("=SU");
  await expect(editor(page)).toBeFocused();
  expect(await wrong()).toEqual([]);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(editor(page)).toBeHidden();
  expect(await wrong()).toEqual([]);
});

test("an export that fails says why, and one that works says so", async ({ page }) => {
  await setUp(page, "Faults", twoTables);
  await hear(page);
  const toast = page.locator(".toast"), why = "This export needs more temporary disk space than the server may use (4 MiB).";
  let refuse = true;
  const waiting: (() => void)[] = [];
  await page.route(/\/export(\.\w+)?\?/, async (route) => {
    if (!refuse) return route.continue();
    await new Promise<void>((ok) => waiting.push(ok));
    await route.fulfill({ status: 507, contentType: "application/json", body: JSON.stringify({ error: why }) });
  });
  const start = async (kind: string) => {
    await menuCommand(page, "File", "Export");
    await page.getByRole("menuitem", { name: kind }).first().click();
    if (/all sheets/.test(kind)) await page.getByRole("dialog").getByRole("button", { name: "Export" }).click();
  };
  for (const [kind, file] of [["CSV", "orders.csv"], ["Parquet", "orders.parquet"], ["Excel workbook (.xlsx), all sheets", "Faults.xlsx"], ["OpenDocument (.ods), all sheets", "Faults.ods"]]) {
    refuse = true;
    await start(kind);
    await expect(toast).toHaveText(/Preparing the file…/);
    await expect.poll(() => waiting.length).toBe(1);
    waiting.pop()!();
    await expect(toast).toContainText(why);
    await expect(toast).not.toContainText("Preparing");
    await expect(page.getByRole("status").filter({ hasText: why })).toHaveCount(1);
    refuse = false;
    const download = page.waitForEvent("download");
    await start(kind);
    expect((await download).suggestedFilename()).toBe(file);
    await expect(toast).toContainText(/^Exported .*/);
    await expect(toast).toContainText(file);
  }
});

test("a sheet keeps what was selected in it and how far it was scrolled", async ({ page }) => {
  await setUp(page, "Places", async (ws) => {
    await ws.call("create_table_from_query", { name: "long", sql: "SELECT i AS a, i * 2 AS b, i * 3 AS c FROM range(25000) r(i)" });
    await sheets("Calc", "Other")(ws);
    // Lines of another size, so that a place is not only a number of rows.
    await ws.call("sheet_resize", { sheet: 1, axis: "rows", start: 0, count: 30, size: 60 });
  });
  const scroll = () => page.locator(".grid-scroller").evaluate((n) => [n.scrollTop, n.scrollLeft]);
  const went = async (name: string) => { await expect(grid(page, name)).toBeVisible(); await expect(tab(page, name)).toHaveAttribute("aria-selected", "true"); };
  const list = async (name: string) => {
    await page.getByRole("button", { name: "All sheets" }).click();
    await page.getByRole("dialog", { name: "All sheets" }).getByText(name, { exact: true }).click();
    await went(name);
  };
  await went("long");
  await goToCell(page, "C12000");
  await page.mouse.move(400, 400);
  await page.mouse.wheel(0, 130);
  await expect.poll(async () => (await scroll())[0]).toBeGreaterThan(1000);
  const long = await scroll();

  // The sheet that is open already stays as it is.
  await list("long");
  await expect(at(page)).toHaveText("C12000");
  expect(await scroll()).toEqual(long);

  await tab(page, "Calc").click();
  await went("Calc");
  await expect(at(page)).toHaveText("A1");
  await goToCell(page, "D900");
  await page.keyboard.press("Shift+ArrowDown");
  await expect(at(page)).toHaveText("D900:D901");
  const calc = await scroll();
  expect(calc[0]).toBeGreaterThan(1000);

  await list("long");
  await expect(at(page)).toHaveText("C12000");
  await expect.poll(scroll).toEqual(long);
  await tab(page, "Calc").click();
  await went("Calc");
  await expect(at(page)).toHaveText("D900:D901");
  await expect.poll(scroll).toEqual(calc);
  // What is typed goes there.
  await tab(page, "Other").click();
  await expect(at(page)).toHaveText("A1");
  await tab(page, "long").click();
  await page.keyboard.press("ArrowDown");
  await expect(at(page)).toHaveText("C12001");
});

test("TODAY says the day of the person's time zone", async ({ page }) => {
  // 26 hours apart: never the same day.
  const day = async (zone: string) => {
    const there = new Server(["--time-zone", zone]);
    try {
      await there.start();
      const wb = await there.createWorkbook("Day"), ws = await there.connect(wb);
      await ws.call("sheet_create", { name: "Day" });
      await page.goto(`${there.url}/w/${wb}`);
      await expect(at(page)).toHaveText("A1");
      const date = () => new Intl.DateTimeFormat("en-CA", { timeZone: zone }).format(new Date()), before = date();
      await page.keyboard.type('=TEXT(TODAY(),"yyyy-mm-dd")');
      await page.keyboard.press("Enter");
      await expect.poll(() => cell(ws, 0, 0, 0)).toMatch(/^\d{4}-\d\d-\d\d$/);
      const shown = await cell(ws, 0, 0, 0);
      ws.close();
      expect([before, date()]).toContain(shown);
      return shown;
    } finally { await there.dispose(); }
  };
  expect(await day("Pacific/Kiritimati")).not.toBe(await day("Etc/GMT+12"));
});

test("the cells have the keyboard after a rename that is given up", async ({ page }) => {
  await setUp(page, "Give up", twoTables);
  await tab(page, "Calc").click();
  const dialog = page.getByRole("dialog");
  for (const leave of [() => page.keyboard.press("Escape"), () => dialog.getByRole("button", { name: "Cancel" }).click()]) {
    await tab(page, "Calc").dblclick();
    await expect(dialog).toBeVisible();
    await leave();
    await expect(dialog).toBeHidden();
    await expect(grid(page, "Calc")).toBeFocused();
    await page.keyboard.press("ControlOrMeta+f");
    await expect(page.getByRole("searchbox", { name: "Find" })).toBeFocused();
    await page.keyboard.press("Escape");
  }
});

test("a table is renamed with its sheet as one step, and not to what a formula reads otherwise", async ({ page }) => {
  await setUp(page, "Rename table", twoTables);
  const dialog = page.getByRole("dialog", { name: "Rename table" });
  await tab(page, "orders").dblclick();
  for (const name of ["TRUE", "false", "2024", "R1C1", "r2c", "A1"]) {
    await dialog.getByLabel("Name").fill(name);
    await dialog.getByRole("button", { name: "Rename" }).click();
    await expect(dialog.getByRole("alert")).toContainText(new RegExp(`“${name}” .*formula.*Choose another name\\.`));
  }
  await dialog.getByLabel("Name").fill("sales");
  await dialog.getByRole("button", { name: "Rename" }).click();
  await expect(dialog).toBeHidden();
  await expect(tab(page, "sales")).toBeVisible();
  await expect(page.locator(".table-chip")).toContainText("sales");
  await page.keyboard.press("ControlOrMeta+z");
  await expect(tab(page, "orders")).toBeVisible();
  await expect(page.locator(".table-chip")).toContainText("orders");
});

test("a file that is not a table is said in plain words", async ({ page }) => {
  await setUp(page, "Not a table", orders);
  const noise = Buffer.from(Array.from({ length: 4000 }, (_, i) => (i * 7919 + (i >> 3) * 31) % 256));
  const dialog = await getFile(page, { name: "image.csv", mimeType: "text/csv", buffer: noise });
  await expect(dialog).toContainText("This is not a table that Alephgrid can read. Choose a CSV, Excel, Parquet, JSON or Arrow file.");
  await expect(dialog).not.toContainText(/sniff|\.uploads|\/var\//);
});

test("the chart button says what it needs, as the menu does", async ({ page }) => {
  await setUp(page, "Chart button", orders);
  const button = page.getByRole("button", { name: "Insert chart" });
  await goToCell(page, "B2:B5");
  await expect(button).toHaveAttribute("aria-disabled", "true");
  await expect(button).toHaveAccessibleDescription("Choose a column of numbers, or use Summarize.");
  // The keyboard reaches it, and pressed it offers what it speaks of.
  await button.focus();
  await expect(button).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator(".toast")).toContainText("Choose a column of numbers, or use Summarize.");
  await expect(page.locator(".toast").getByRole("button", { name: "Summarize" })).toBeVisible();
  await goToCell(page, "C2:C5");
  await expect(button).toBeEnabled();
});

test("the note of an error does not lead to a sheet that is not shown", async ({ page }) => {
  await setUp(page, "Error note", async (ws) => {
    await ws.call("create_table_from_query", { name: "a", sql: "SELECT i AS id FROM range(3) r(i)" });
    await ws.call("create_table_from_query", { name: "b", sql: "SELECT i AS id FROM range(5) r(i)" });
    await sheets("Calc", "Hidden")(ws);
    await ws.call("sheet_set", { sheet: 2, inputs: [{ row: 0, column: 0, value: "=SUM(a[id]*b[id])", base: null }] });
  });
  await tab(page, "Calc").click();
  await goToCell(page, "A2");
  await goToCell(page, "A1");
  const note = page.locator(".cell-note");
  await expect(note).toContainText("#N/A");
  await expect(note).not.toContainText("_rf_");
  await expect(note.getByRole("button", { name: "Go to source" })).toHaveCount(0);
});
