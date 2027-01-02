// What the page has not read yet is not replaced without a question (#458). Somebody who opens a sheet, or goes to a
// cell far down, can be faster than the page: they type, paste or press Delete while the cell still says "loading".
// Nobody saw what it holds, so that may not be gone without a word. The page asks first, and Overwrite does what was
// asked for. Nothing is asked about a cell that is empty, about what this person put there, or about what was on the
// screen before and that nobody changed.
//
// The page's connection is in the hands of the test (line.ts). After `line.hold()` no cells come, until
// `line.release()`.

import { expect, test, type Page } from "@playwright/test";
import { Server, goToCell, menuCommand, menuItem, type WsClient } from "./server";
import { Line, bar, editor, errors, goOn, listen, noneIsLost, note, reason, selected, status } from "./line";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
const clients: WsClient[] = [];
test.afterEach(() => { for (const ws of clients.splice(0)) ws.close(); });

const tab = (page: Page, name: string) => page.getByRole("tab", { name, exact: true });
/** The name of the sheet that is open. */
const open = (page: Page) => page.locator('.tab[aria-selected="true"] .tab-name');
/** The question that comes before something is replaced that the person did not see, */
const question = (page: Page, about = "") => page.locator(".toast-error").filter({ has: page.getByRole("button", { name: "Overwrite" }), hasText: about });
/** and the answer: it is to be replaced. */
const overwrite = (page: Page) => question(page).getByRole("button", { name: "Overwrite" }).click();
/** This cell is selected, and not read. */
const unread = (page: Page, cell: string) => expect(selected(page)).toHaveAttribute("aria-label", new RegExp(`^${cell}(, \\w+)?: loading`));

/** A page on a workbook with the sheets Plan and Other, and with what `fill` puts there. Plan is open, and read. */
async function start(page: Page, fill: (ws: WsClient) => Promise<unknown> = async () => {}, line = new Line(), first = /^A1: (?!loading)/) {
  const wb = await server.createWorkbook("Unseen"), ws = await server.connect(wb);
  clients.push(ws);
  for (const name of ["Plan", "Other"]) await ws.call("sheet_create", { name });
  await fill(ws);
  await listen(page);
  await page.addInitScript(() => {
    // The page waits for the text that it copies. The clipboard of this computer stays as it is.
    navigator.clipboard.writeText = async () => {};
    navigator.clipboard.write = async (items) => { for (const item of items) await item.getType("text/plain"); };
  });
  await line.tap(page);
  await page.goto(`${server.url}/w/${wb}`);
  await expect(selected(page)).toHaveAttribute("aria-label", first);
  await expect(page.locator(".grid-host")).toBeFocused();
  return { ws, line };
}

/** Without these it is column B of Plan. */
type Where = { sheet?: number; column?: number };
const OTHER = 1, A = 0, C = 2, D = 3;
/** Somebody else enters `values` in the cells from row `row` down. Null leaves one out. */
const put = (ws: WsClient, row: number, values: (string | null)[], { sheet = 0, column = 1 }: Where = {}) =>
  ws.call("sheet_set", { sheet, inputs: values.flatMap((value, i) => value === null ? [] : [{ row: row - 1 + i, column, value }]) });
/** What so many cells from row `row` down hold, as it is stored. Null is an empty one. */
async function cells(ws: WsClient, row: number, count: number, { sheet = 0, column = 1 }: Where = {}): Promise<(string | null)[]> {
  const { rows } = await ws.call("sheet_fetch", { sheet, row_start: row - 1, row_count: count, column_start: column, column_count: 1 });
  return Array.from({ length: count }, (_, i) => rows[i]?.[0]?.[0] ?? null);
}
/** The same of a Table. Its records begin in row 2. */
async function recordsOf(ws: WsClient, table: string) {
  const { view_id } = await ws.call("open_view", { spec: { table, sort: [], filters: [] } });
  const records = async (row: number, count: number, column: number): Promise<unknown[]> =>
    (await ws.call("fetch", { view_id, row_start: row - 2, row_count: count, column_start: column, column_count: 1 })).rows.map((x: unknown[]) => x[0]);
  return { view_id, records };
}
const sheetOf = async (ws: WsClient, name: string): Promise<{ index: number; layout: number; tables?: { name: string }[] }> =>
  (await ws.call("sheets")).find((s: { name: string }) => s.name === name);

const type = async (page: Page, text: string) => { await page.keyboard.type(text); await page.keyboard.press("Enter"); };
/** Text from another app, or what was copied here, as an event of its own. */
const paste = (page: Page, text: string) => page.evaluate((text) => {
  const data = new DataTransfer(), event = new Event("paste", { bubbles: true, cancelable: true });
  data.setData("text/plain", text);
  Object.defineProperty(event, "clipboardData", { value: data });
  document.querySelector(".grid-host")!.dispatchEvent(event);
}, text);
/** Leave a sheet and open it again: its cells are to be read again. */
async function awayAndBack(page: Page, name = "Plan") {
  const between = name === "Plan" ? "Other" : "Plan";
  await tab(page, between).click();
  await expect(open(page)).toHaveText(between);
  await tab(page, name).click();
  await expect(open(page)).toHaveText(name);
}
/** Undo, or Redo with its `key`, while the sheet Other is open. Then Plan is open again, and its cells do not come. */
async function undoFromOther(page: Page, line: Line, key = "ControlOrMeta+z") {
  await tab(page, "Other").click();
  await expect(open(page)).toHaveText("Other");
  // What was held of Plan comes too late now. The cells of Other come at once: after an Undo the page waits for them.
  line.release();
  await goToCell(page, "A1");
  await expect(selected(page)).toHaveAttribute("aria-label", "A1: empty");
  await page.keyboard.press(key);
  // This key is for the cells as they are then, so it waits until the page is done with the Undo.
  await page.keyboard.press("ArrowDown");
  await expect(selected(page)).toHaveAttribute("aria-label", "A2: empty");
  line.hold();
  await tab(page, "Plan").click();
  await expect(open(page)).toHaveText("Plan");
}
/** What the note keeps for a cell is taken up there again, and entered. */
async function correct(page: Page, cell: string, text: string) {
  await note(page).getByRole("button", { name: `Correct ${cell}` }).click();
  await expect(editor(page)).toHaveValue(text);
  await page.keyboard.press("Enter");
}

// ------------------------------------------------------------------ the first screen of a sheet

const THEIRS = ["theirs 1", "theirs 2", "theirs 3", "theirs 4"];

/** The sheet Other, where somebody else filled B1:B4, is opened for the first time. B1 is selected, and nothing is read. */
async function firstScreen(page: Page) {
  const all = await start(page, (ws) => put(ws, 1, THEIRS, { sheet: OTHER }));
  all.line.hold();
  await tab(page, "Other").click();
  await page.keyboard.press("ArrowRight");
  await unread(page, "B1");
  return { ...all, other: () => cells(all.ws, 1, 4, { sheet: OTHER }) };
}

type Act = (page: Page) => Promise<void>;
for (const [what, act, asks, after] of [
  ["a typed value", (page) => type(page, "mine"), "B1 is not empty", ["mine", ...THEIRS.slice(1)]],
  ["a paste", (page) => paste(page, "p1\np2"), "Nothing was pasted. B1 and B2 are not empty", ["p1", "p2", ...THEIRS.slice(2)]],
  ["Delete on two cells", async (page) => { await page.keyboard.press("Shift+ArrowDown"); await page.keyboard.press("Delete"); },
    "B1 and B2 are not empty", [null, null, ...THEIRS.slice(2)]],
  ["a fill down", async (page) => { for (const key of ["Shift+ArrowDown", "Shift+ArrowDown", "ControlOrMeta+d"]) await page.keyboard.press(key); },
    "Nothing was filled. B2 and B3 are not empty", ["theirs 1", "theirs 1", "theirs 1", "theirs 4"]],
  ["the date of today", (page) => page.keyboard.press("ControlOrMeta+;"), "B1 is not empty", [expect.stringMatching(/\d{4}/), ...THEIRS.slice(1)]],
] as [string, Act, string, unknown[]][]) test(`the first screen of a sheet, before it is read: ${what} asks first`, async ({ page }) => {
  const { line, other } = await firstScreen(page);
  await act(page);
  await expect(question(page)).toContainText(asks);
  expect(await other()).toEqual(THEIRS);
  await overwrite(page);
  await expect.poll(other).toEqual(after);
  line.release();
});

test("the first screen of a sheet, before it is read: cells that were cut in another sheet ask first", async ({ page }) => {
  const { ws, line } = await start(page, async (ws) => { await put(ws, 1, ["src"], { column: A }); await put(ws, 1, THEIRS, { sheet: OTHER }); });
  await page.keyboard.press("ControlOrMeta+x");
  await expect(page.locator(".toast", { hasText: "Cut." })).toBeVisible();
  line.hold();
  await tab(page, "Other").click();
  await page.keyboard.press("ArrowRight");
  await unread(page, "B1");
  await paste(page, "src");
  await expect(question(page)).toContainText("Nothing was moved. B1 is not empty");
  expect(await cells(ws, 1, 4, { sheet: OTHER })).toEqual(THEIRS);
  expect(await cells(ws, 1, 1, { column: A })).toEqual(["src"]);
  await overwrite(page);
  await expect.poll(() => cells(ws, 1, 4, { sheet: OTHER })).toEqual(["src", ...THEIRS.slice(1)]);
  expect(await cells(ws, 1, 1, { column: A })).toEqual([null]);
  line.release();
});

for (const [when, come] of [
  ["left and opened again", (page) => awayAndBack(page, "Other")],
  ["scrolled down and back up", async (page) => { for (const key of ["PageDown", "PageDown", "PageUp", "PageUp", "PageUp"]) await page.keyboard.press(key); }],
] as [string, Act][]) test(`the first screen of a sheet that was ${when}, and is still not read: a typed value asks first`, async ({ page }) => {
  const { line, other } = await firstScreen(page);
  await come(page);
  await unread(page, "B1");
  await type(page, "mine");
  await expect(question(page)).toContainText("B1 is not empty");
  expect(await other()).toEqual(THEIRS);
  line.release();
});

test("the first screen of a workbook that was just opened, before it is read: a typed value asks first", async ({ page }) => {
  const line = new Line();
  line.hold();
  const { ws } = await start(page, (ws) => put(ws, 1, THEIRS), line, /^A1: loading/);
  await page.keyboard.press("ArrowRight");
  await unread(page, "B1");
  await type(page, "mine");
  await expect(question(page)).toContainText("B1 is not empty");
  expect(await cells(ws, 1, 4)).toEqual(THEIRS);
  line.release();
});

/** The Table costs in a sheet of its own, and somebody else's notes in the three cells beside it. It is opened for the
 *  first time, `keys` are pressed, and nothing is read. */
async function firstRecords(page: Page, ...keys: string[]) {
  const all = await start(page, async (ws) => {
    await ws.call("create_table_from_query", { name: "costs", sql: "SELECT * FROM (VALUES ('Rent', 10), ('Food', 20), ('Gas', 30), ('Oil', 40)) v(item, cost)" });
    await put(ws, 2, ["beside 1", "beside 2", "beside 3"], { sheet: (await sheetOf(ws, "costs")).index, column: C });
  });
  const { records } = await recordsOf(all.ws, "costs"), { index } = await sheetOf(all.ws, "costs");
  all.line.hold();
  await tab(page, "costs").click();
  for (const key of keys) await page.keyboard.press(key);
  return { ...all, costs: () => records(2, 4, 1), beside: () => cells(all.ws, 2, 3, { sheet: index, column: C }) };
}

test("the first screen of a table, before it is read: a typed value asks first", async ({ page }) => {
  const { line, costs } = await firstRecords(page, "ArrowRight");
  await unread(page, "B2");
  await type(page, "77");
  await expect(question(page)).toContainText("B2 is not empty");
  expect(await costs()).toEqual([10, 20, 30, 40]);
  await overwrite(page);
  await expect.poll(costs).toEqual([77, 20, 30, 40]);
  line.release();
});

test("the first screen of a table, before it is read: a paste over records and the cells beside them asks first", async ({ page }) => {
  const { line, costs, beside } = await firstRecords(page, "ArrowRight", "ArrowDown");
  await unread(page, "B3");
  await paste(page, "1\tx\n2\ty");
  await expect(question(page)).toContainText("B3, B4, C3 and 1 more are not empty");
  expect([await costs(), await beside()]).toEqual([[10, 20, 30, 40], ["beside 1", "beside 2", "beside 3"]]);
  await overwrite(page);
  await expect.poll(async () => [await costs(), await beside()]).toEqual([[10, 1, 2, 40], ["beside 1", "x", "y"]]);
  line.release();
});

// ------------------------------------------------------------------ several values, one after the other

const why = (cell: string) => `${cell} is not empty`, FAR = ["B901", "B902", "B903"];

test("three values typed one after the other over cells that were not read: one is asked about, the others are in the note, and none is lost", async ({ page }) => {
  const theirs = ["theirs 901", "theirs 902", "theirs 903"], typed = ["one", "two", "three"];
  const { ws, line } = await far(page, ...theirs);
  await goToCell(page, "B901");
  await unread(page, "B901");
  for (const value of typed) await type(page, value);
  await expect(question(page, "B901 is not empty")).toBeVisible();
  line.release();
  await noneIsLost(page, { sheet: "Plan", cells: FAR, typed, why, now: () => cells(ws, 901, 3), theirs });
});

test("three values typed one after the other over records that were not read: one is asked about, the others are in the note, and none is lost", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => ws.call("create_table_from_query", { name: "costs", sql: "SELECT 'item ' || i AS item, i AS cost FROM range(1, 1001) t(i) ORDER BY i" }));
  const { records } = await recordsOf(ws, "costs"), typed = ["1", "2", "3"];
  line.hold();
  await tab(page, "costs").click();
  await goToCell(page, "B901");
  await unread(page, "B901");
  for (const value of typed) await type(page, value);
  await expect(question(page, "B901 is not empty")).toBeVisible();
  line.release();
  await noneIsLost(page, { sheet: "costs", cells: FAR, typed, why, now: () => records(901, 3, 1), theirs: [900, 901, 902], mine: [1, 2, 3] });
});

test("three values typed into a sheet that was opened without a connection: once it is back one is asked about, the others are in the note, and none is lost", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => put(ws, 1, THEIRS, { sheet: OTHER })), typed = ["one", "two", "three"];
  line.down = true;
  line.cut();
  await expect(status(page)).not.toHaveText("Saved");
  await tab(page, "Other").click();
  await page.keyboard.press("ArrowRight");
  await unread(page, "B1");
  for (const value of typed) await type(page, value);
  await expect(status(page)).toHaveText(/^Not saved/);
  line.down = false;
  await goOn(page);
  await noneIsLost(page, { sheet: "Other", cells: ["B1", "B2", "B3"], typed, why, now: () => cells(ws, 1, 3, { sheet: OTHER }), theirs: THEIRS.slice(0, 3) });
});

test("a value typed while the question about a paste waits for its answer: the question stays, and the value is in the note when it is refused", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901", "theirs 902", null, "theirs 904"), now = () => cells(ws, 901, 4);
  await goToCell(page, "B901");
  await paste(page, "1\n2");
  const asked = question(page, "Nothing was pasted. B901 and B902 are not empty");
  await expect(asked).toBeVisible();
  await goToCell(page, "B904");
  await unread(page, "B904");
  await type(page, "mine");
  line.release();
  await expect(note(page)).toContainText("Plan!B904, “mine”. Not saved: B904 is not empty");
  await expect(asked).toBeVisible();
  expect(await now()).toEqual(["theirs 901", "theirs 902", null, "theirs 904"]);
  await overwrite(page);
  await expect.poll(now).toEqual(["1", "2", null, "theirs 904"]);
  await correct(page, "Plan!B904", "mine");
  await expect.poll(now).toEqual(["1", "2", null, "mine"]);
  await expect(note(page)).toBeHidden();
});

test("a value typed into a cell of a paste while the question about it waits: after Overwrite it goes over the pasted value, and asks nothing", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901", "theirs 902"), now = () => cells(ws, 901, 2);
  await goToCell(page, "B901");
  await paste(page, "1\n2");
  await expect(question(page, "Nothing was pasted. B901 and B902 are not empty")).toBeVisible();
  await goToCell(page, "B902");
  await type(page, "mine");
  await expect(note(page)).toContainText("Plan!B902, “mine”. Not saved: B902 is not empty");
  expect(await now()).toEqual(["theirs 901", "theirs 902"]);
  await overwrite(page);
  await expect.poll(now).toEqual(["1", "2"]);
  await correct(page, "Plan!B902", "mine");
  await expect.poll(now).toEqual(["1", "mine"]);
  await expect(note(page)).toBeHidden();
  await expect(question(page)).toHaveCount(0);
  line.release();
});

test("the same cell typed twice while the question waits: Overwrite enters the first value, and the second is in the note", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901"), now = () => cells(ws, 901, 1);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "one");
  await expect(question(page, why("B901"))).toBeVisible();
  await goToCell(page, "B901");
  await type(page, "two");
  await expect(note(page)).toContainText("Plan!B901, “two”. Not saved: B901 is not empty");
  await expect(question(page, why("B901"))).toBeVisible();
  expect(await now()).toEqual(["theirs 901"]);
  await overwrite(page);
  await expect.poll(now).toEqual(["one"]);
  // The person knows what they entered there, so this one asks nothing.
  await correct(page, "Plan!B901", "two");
  await expect.poll(now).toEqual(["two"]);
  await expect(note(page)).toBeHidden();
  await expect(question(page)).toHaveCount(0);
  line.release();
});

test("the same record typed twice while the question waits, and somebody else changes it after Overwrite: the second value asks again", async ({ page }) => {
  const { ws, line, view_id, records } = await big(page), city = () => records(901, 1, CITY);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "one");
  await expect(question(page, why("B901"))).toBeVisible();
  await goToCell(page, "B901");
  await type(page, "two");
  await expect(note(page)).toContainText("big!B901, “two”. Not saved: B901 is not empty");
  await overwrite(page);
  await expect.poll(city).toEqual(["one"]);
  await ws.call("edit", { view_id, edits: [{ row: 899, column: "city", value: "theirs again" }] });
  await correct(page, "big!B901", "two");
  await expect(question(page)).toContainText("omeone else changed");
  expect(await city()).toEqual(["theirs again"]);
  await overwrite(page);
  await expect.poll(city).toEqual(["two"]);
  line.release();
});

test("a formula beside a Table that is refused while the question about a value waits is in the note, and is entered from there", async ({ page }) => {
  const { ws, line, records } = await big(page), { index } = await sheetOf(ws, "big");
  const now = async () => [...await records(901, 1, CITY), ...await cells(ws, 901, 1, { sheet: index, column: D })];
  await put(ws, 901, ["theirs D"], { sheet: index, column: D });
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await expect(question(page, why("B901"))).toBeVisible();
  await goToCell(page, "D901");
  await unread(page, "D901");
  await type(page, "=A901*2");
  await expect(note(page)).toContainText("big!D901, “=A901*2”. Formula not saved: D901 is not empty");
  await expect(question(page, why("B901"))).toBeVisible();
  expect(await now()).toEqual(["theirs 901", "theirs D"]);
  await overwrite(page);
  await expect.poll(now).toEqual(["mine", "theirs D"]);
  // Its column is not empty, so this is the formula of one cell and not of a new column. The id in A901 is 900.
  await correct(page, "big!D901", "=A901*2");
  await expect.poll(now).toEqual(["mine", "1800"]);
  await expect(note(page)).toBeHidden();
  await expect(question(page)).toHaveCount(0);
  line.release();
});

// ------------------------------------------------------------------ the question goes, and its value stays

// One message shows at a time, so the question goes when another one comes. The value that it is about does not.
for (const [what, act, says] of [
  ["a paste in empty cells right after it", async (page) => { await goToCell(page, "C901"); await paste(page, "p1\np2"); }, "Pasted 2 cells"],
  ["Delete in the next cell, which asks too", (page) => page.keyboard.press("Delete"), "B902 is not empty"],
] as [string, Act, string][]) test(`a typed value that is refused is not lost with its question: ${what}`, async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901", "theirs 902"), now = () => cells(ws, 901, 2);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await act(page);
  await expect(page.locator(".toast", { hasText: says })).toBeVisible();
  line.release();
  await expect(note(page)).toContainText("Plan!B901, “mine”. Not saved: B901 is not empty");
  expect(await now()).toEqual(["theirs 901", "theirs 902"]);
  // The person was told what is there, so the same question does not come again.
  await correct(page, "Plan!B901", "mine");
  await expect.poll(now).toEqual(["mine", "theirs 902"]);
  await expect(note(page)).toBeHidden();
});

for (const [what, cell, text, says, after] of [
  ["a value typed into a record", "B901", "mine", "Not saved: B901 is not empty", ["mine", "theirs D"]],
  // D is not empty, so this is the formula of one cell. The id in A901 is 900.
  ["a formula typed beside a Table", "D901", "=A901*2", "Formula not saved: D901 is not empty", ["theirs 901", "1800"]],
] as [string, string, string, string, string[]][]) test(`${what} that is refused is not lost with its question: another message takes its place`, async ({ page }) => {
  const { ws, line, records } = await big(page), { index } = await sheetOf(ws, "big");
  const now = async () => [...await records(901, 1, CITY), ...await cells(ws, 901, 1, { sheet: index, column: D })];
  await put(ws, 901, ["theirs D"], { sheet: index, column: D });
  await goToCell(page, cell);
  await unread(page, cell);
  await type(page, text);
  await expect(question(page, why(cell))).toBeVisible();
  await goToCell(page, "F901");
  await paste(page, "p1\np2");
  await expect(page.locator(".toast", { hasText: "Pasted 2 cells" })).toBeVisible();
  line.release();
  await expect(note(page)).toContainText(`big!${cell}, “${text}”. ${says}`);
  expect(await now()).toEqual(["theirs 901", "theirs D"]);
  await correct(page, `big!${cell}`, text);
  await expect.poll(now).toEqual(after);
  await expect(note(page)).toBeHidden();
});

test("a typed value that is refused is not lost with its question: nobody answers, and the question goes by itself", async ({ page }) => {
  await page.clock.install();
  const { ws, line } = await far(page, "theirs 901"), now = () => cells(ws, 901, 1);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await expect(question(page, why("B901"))).toBeVisible();
  line.release();
  // It stays for 16 seconds.
  await page.clock.fastForward(60_000);
  await expect(question(page)).toHaveCount(0);
  await expect(note(page)).toContainText("Plan!B901, “mine”. Not saved: B901 is not empty");
  expect(await now()).toEqual(["theirs 901"]);
  await correct(page, "Plan!B901", "mine");
  await expect.poll(now).toEqual(["mine"]);
  await expect(note(page)).toBeHidden();
});

for (const [answer, does, holds] of [
  ["Close", "gives the value up", "theirs 901"],
  ["Overwrite", "enters the value", "mine"],
]) test(`${answer} on the question about a typed value ${does}: it does not come back in the note`, async ({ page }) => {
  await page.clock.install();
  const { ws, line } = await far(page, "theirs 901"), now = () => cells(ws, 901, 1);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await expect(question(page, why("B901"))).toBeVisible();
  line.release();
  await question(page).getByRole("button", { name: answer }).click();
  await expect.poll(now).toEqual([holds]);
  // Not when the time of the question is over, and not with the next message.
  await page.clock.fastForward(60_000);
  await goToCell(page, "A1");
  await page.keyboard.press("ControlOrMeta+c");
  await expect(page.locator(".toast", { hasText: "Copied 1 cell" })).toBeVisible();
  await type(page, "next");
  await expect.poll(() => cells(ws, 1, 1, { column: A })).toEqual(["next"]);
  await expect(note(page)).toBeHidden();
  expect(await now()).toEqual([holds]);
});

test("the question about a typed value goes when a later one is saved in the same cell", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901");
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "one");
  await expect(question(page, why("B901"))).toBeVisible();
  line.release();
  await goToCell(page, "B901");
  await expect(bar(page)).toHaveValue("theirs 901");
  await type(page, "two");
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["two"]);
  await expect(status(page)).toHaveText("Saved");
  // Now, and not because its 16 seconds are over.
  await expect(question(page)).toHaveCount(0, { timeout: 5_000 });
  // The older value is not in the note either, also not a moment later.
  await type(page, "next");
  await expect.poll(() => cells(ws, 901, 2)).toEqual(["two", "next"]);
  await expect(note(page)).toBeHidden();
});

test("a typed value that is refused is not lost with its question: another message comes before the page has read again what the cell holds", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901"), now = () => cells(ws, 901, 1), late: string[] = [];
  // The page reads this one cell when the value is refused. The answer is kept back.
  line.retell = (said) => {
    const { result } = JSON.parse(said);
    if (result?.row_start !== 900 || result.column_start !== 1) return said;
    late.push(said);
    return "{}";
  };
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await expect(question(page, why("B901"))).toBeVisible();
  await goToCell(page, "C901");
  await paste(page, "p1\np2");
  await expect(page.locator(".toast", { hasText: "Pasted 2 cells" })).toBeVisible();
  await expect(note(page)).toContainText("Plan!B901, “mine”. Not saved: B901 is not empty");
  await expect.poll(() => late.length).toBe(1);
  // It comes now. The person was told what is there, so the same question does not come again.
  line.retell = (said) => said;
  line["page"].send(late[0]);
  await correct(page, "Plan!B901", "mine");
  await expect.poll(now).toEqual(["mine"]);
  await expect(note(page)).toBeHidden();
  line.release();
});

for (const [then, act, holds] of [
  ["Overwrite enters the first one", overwrite, "one"],
  ["nobody answers the question", (page) => page.clock.fastForward(60_000), "theirs 901"],
] as [string, Act, string][]) test(`three values typed into one cell at once: the question is about the first one, and the note has only the last one, also when ${then}`, async ({ page }) => {
  await page.clock.install();
  const { ws, line } = await far(page, "theirs 901"), now = () => cells(ws, 901, 1);
  const last = async () => {
    await expect(note(page)).toContainText("Plan!B901, “three”. Not saved");
    await expect(note(page)).not.toContainText(/And \d+ more/);
  };
  await goToCell(page, "B901");
  await unread(page, "B901");
  // The first one is answered when all three are typed.
  line.intercept("sheet_set");
  await type(page, "one");
  await expect.poll(() => line.caught?.op).toBe("sheet_set");
  for (const value of ["two", "three"]) {
    await page.keyboard.press("ArrowUp");
    await type(page, value);
  }
  line.pass();
  await last();
  await expect(question(page, why("B901"))).toBeVisible();
  expect(await now()).toEqual(["theirs 901"]);
  line.release();
  await expect(selected(page)).toHaveAttribute("aria-label", "B902: empty");
  await act(page);
  await expect(question(page)).toHaveCount(0);
  await expect.poll(now).toEqual([holds]);
  await expect(status(page)).toHaveText("Saved");
  // The first one is older, so it does not take the place of the last one, and does not come back beside it.
  await last();
  await correct(page, "Plan!B901", "three");
  await expect.poll(now).toEqual(["three"]);
  await expect(note(page)).toBeHidden();
  await expect(question(page)).toHaveCount(0);
});

for (const [when, late] of [["was refused before that", false], ["is refused only after that", true]] as const) test(`Overwrite pressed from another sheet enters the older value, and a newer one of the same cell stays in the note: it ${when}`, async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901"), now = () => cells(ws, 901, 1);
  const newer = () => expect(note(page)).toContainText("Plan!B901, “two”. Not saved: B901 is not empty");
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "one");
  await expect(question(page, why("B901"))).toBeVisible();
  if (late) line.intercept("sheet_set");
  await page.keyboard.press("ArrowUp");
  await type(page, "two");
  if (late) await expect.poll(() => line.caught?.op).toBe("sheet_set"); else await newer();
  await tab(page, "Other").click();
  await expect(open(page)).toHaveText("Other");
  await overwrite(page);
  if (late) line.pass();
  await newer();
  await expect.poll(now).toEqual(["one"]);
  await expect(status(page)).toHaveText("Saved");
  await newer();
  line.release();
  // Its sheet is opened again for it. The person knows what they entered there, so nothing is asked.
  await correct(page, "Plan!B901", "two");
  await expect(open(page)).toHaveText("Plan");
  await expect.poll(now).toEqual(["two"]);
  await expect(note(page)).toBeHidden();
  await expect(question(page)).toHaveCount(0);
});

for (const [what, op, setUp] of [
  ["an ordinary cell", "sheet_set", async (page) => { const { ws, line } = await far(page, "theirs 901"); return { line, now: () => cells(ws, 901, 1) }; }],
  ["a record", "edit", async (page) => { const { line, records } = await big(page); return { line, now: () => records(901, 1, CITY) }; }],
] as [string, string, (page: Page) => Promise<{ line: Line; now: () => Promise<unknown[]> }>][]) test(`a value typed into ${what}, and Delete there before the answer: when the value is refused, Delete asks in its turn, and Overwrite clears the cell`, async ({ page }) => {
  const { line, now } = await setUp(page);
  await goToCell(page, "B901");
  await unread(page, "B901");
  line.intercept(op);
  await type(page, "mine");
  await expect.poll(() => line.caught?.op).toBe(op);
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("Delete");
  line.pass();
  // The question is about Delete now: the one about the value went, and the value is in the note.
  await expect(note(page)).toContainText("B901, “mine”. Not saved: B901 is not empty");
  await expect(question(page, why("B901"))).toBeVisible();
  expect(await now()).toEqual(["theirs 901"]);
  await overwrite(page);
  await expect.poll(now).toEqual([null]);
  // Delete came later than the value, so that one is given up.
  await expect(note(page)).toBeHidden();
  await expect(question(page)).toHaveCount(0);
  line.release();
});

/** These are entered in the selected cell one after the other, and `key` is pressed there, all before the server gets the
 *  first of them. */
async function atOnce(page: Page, line: Line, op: string, entries: string[], key = "Delete") {
  line.intercept(op);
  for (const text of entries) {
    await type(page, text);
    await expect.poll(() => line.caught?.op).toBe(op);
    await page.keyboard.press("ArrowUp");
  }
  await page.keyboard.press(key);
}
/** A Table with whole numbers in its second column. B2 is selected, and holds 10. */
async function costs(page: Page) {
  const { ws, line } = await start(page, (ws) => ws.call("create_table_from_query", { name: "costs", sql: "SELECT * FROM (VALUES ('Rent', 10), ('Food', 20), ('Gas', 30)) t(item, cost)" }));
  const { view_id, records } = await recordsOf(ws, "costs");
  await tab(page, "costs").click();
  await expect(bar(page)).toHaveValue("Rent");
  await goToCell(page, "B2");
  await expect(selected(page)).toHaveAttribute("aria-label", "B2, cost: 10");
  return { ws, line, view_id, now: () => records(2, 3, 1), sent: () => line.sent.flatMap((x) => x.edits ?? []).map((e) => e.value) };
}
const NO_NUMBER = 'Not saved: "cost" holds whole numbers, and "abc" is not one';
/** Delete did nothing, and says why at the cell, and these are the costs. */
const givenUp = (page: Page, now: () => Promise<unknown[]>, costs: unknown[]) =>
  expect.poll(async () => [await page.locator(".grid-note").allInnerTexts(), await now()]).toEqual([["Not saved: the entry made in this cell just before was refused."], costs]);

for (const [what, cell, last, theirs, setUp] of [
  ["an ordinary cell that nobody saw", "B901", "two", "theirs 901", async (page) => {
    const { ws, line } = await far(page, "theirs 901");
    await goToCell(page, "B901");
    await unread(page, "B901");
    await atOnce(page, line, "sheet_set", ["one", "two"]);
    return { line, now: () => cells(ws, 901, 1) };
  }],
  ["a record that somebody else changes meanwhile", "B2", "6", 99, async (page) => {
    const { ws, line, view_id, now } = await costs(page);
    await atOnce(page, line, "edit", ["5", "6"]);
    await ws.call("edit", { view_id, edits: [{ row: 0, column: "cost", value: "99" }] });
    return { line, now: async () => (await now()).slice(0, 1) };
  }],
] as [string, string, string, unknown, (page: Page) => Promise<{ line: Line; now: () => Promise<unknown[]> }>][]) test(`two values typed into ${what}, and Delete there, all before the first answer: Delete asks in its turn, and Overwrite clears the cell`, async ({ page }) => {
  const { line, now } = await setUp(page);
  line.pass();
  // The first value was refused for what the cell holds, and the second with it.
  await expect(note(page)).toContainText(`${cell}, “${last}”. Not saved: the entry made in this cell just before was refused`);
  await expect(question(page, why(cell))).toBeVisible();
  expect(await now()).toEqual([theirs]);
  await overwrite(page);
  await expect.poll(now).toEqual([null]);
  await expect(note(page)).toBeHidden();
  await expect(question(page)).toHaveCount(0, { timeout: 5_000 });
});

// Delete asks only about what the cell holds. A text that its column refuses waits to be corrected, and the cell is not
// cleared under it. The entries of a Table are sent one after the other, so what is sent last tells that Delete was not.
for (const key of ["Delete", "Backspace"]) test(`a value, a text that its column refuses, and ${key}, all before the first answer: the value stays, and the corrected text is saved without a question`, async ({ page }) => {
  const { line, now, sent } = await costs(page);
  await atOnce(page, line, "edit", ["5", "abc"], key);
  line.pass();
  await expect(editor(page)).toHaveValue("abc");
  await expect(reason(page)).toContainText(NO_NUMBER);
  await givenUp(page, now, [5, 20, 30]);
  await editor(page).fill("7");
  await page.keyboard.press("Enter");
  await expect.poll(now).toEqual([7, 20, 30]);
  expect(sent()).toEqual(["5", "abc", "7"]);
  expect(await errors(page)).toEqual([]);
});

test("a value, a text that its column refuses, and Delete, all before the first answer: the value is still there when the text is given up with Escape", async ({ page }) => {
  const { line, now, sent } = await costs(page);
  await atOnce(page, line, "edit", ["5", "abc"]);
  line.pass();
  await expect(editor(page)).toHaveValue("abc");
  await givenUp(page, now, [5, 20, 30]);
  await page.keyboard.press("Escape");
  await expect(editor(page)).toBeHidden();
  await goToCell(page, "B4");
  await type(page, "44");
  await expect.poll(now).toEqual([5, 20, 44]);
  expect(sent()).toEqual(["5", "abc", "44"]);
  expect(await errors(page)).toEqual([]);
});

test("a value, a text that its column refuses, and Delete, all before the first answer, and something typed in another cell by then: the text waits in the note, and is saved from there without a question", async ({ page }) => {
  const { line, now, sent } = await costs(page);
  await atOnce(page, line, "edit", ["5", "abc"]);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.type("44");
  line.pass();
  await expect(note(page)).toContainText(`costs!B2, “abc”. ${NO_NUMBER}`);
  await page.keyboard.press("Enter");
  await expect.poll(now).toEqual([5, 20, 44]);
  await note(page).getByRole("button", { name: "Correct costs!B2" }).click();
  await expect(editor(page)).toHaveValue("abc");
  await editor(page).fill("7");
  await page.keyboard.press("Enter");
  await expect.poll(now).toEqual([7, 20, 44]);
  await expect(note(page)).toBeHidden();
  expect(sent()).toEqual(["5", "abc", "44", "7"]);
  expect(await errors(page)).toEqual([]);
});

// A text in an ordinary cell can come back before it is sent. What the person enters over it meanwhile is saved, and when
// the text is corrected then, nobody else is blamed for that.
for (const [what, asks, text, good, is, again] of [
  ["a formula that cannot be read", "sheet_check_formula", "=1+", "=1+1", "2", async () => {}],
  ["a value that the rule of the cell does not allow", "sheet_rule_check", "abc", "7", "7", (page) => page.getByRole("button", { name: "Edit again" }).click()],
] as [string, string, string, string, string, Act][]) for (const [then, later, act] of [
  ["another value", "9", (page) => type(page, "9")],
  ["Delete", null, (page) => page.keyboard.press("Delete")],
] as [string, string | null, Act][]) test(`${what}, and ${then} in that cell before the answer: the corrected text is saved, and nobody is blamed`, async ({ page }) => {
  const { ws, line } = await start(page, async (ws) => {
    await put(ws, 2, ["20"]);
    await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [], validations: [{ area: { row: 1, column: 1, rows: 1, columns: 1 }, kind: "whole", min: 1, max: 100, alert: "stop" }] } });
  }), now = () => cells(ws, 2, 1);
  await goToCell(page, "B2");
  await expect(selected(page)).toHaveAttribute("aria-label", "B2: 20");
  line.intercept(asks);
  await type(page, text);
  await expect.poll(() => line.caught?.op).toBe(asks);
  await page.keyboard.press("ArrowUp");
  await act(page);
  line.pass();
  await again(page);
  await expect(editor(page)).toHaveValue(text);
  await expect.poll(now).toEqual([later]);
  await expect(selected(page)).toHaveAttribute("aria-label", `B2: ${later ?? "empty"}`);
  await expect(status(page)).toHaveText("Saved");
  await editor(page).fill(good);
  await page.keyboard.press("Enter");
  await expect.poll(async () => [await now(), await errors(page)]).toEqual([[is], []]);
});

for (const stays of [true, false]) test(`leaving the workbook while the question about a typed value waits asks first, and the value is ${stays ? "still there when the person stays" : "given up when they leave"}`, async ({ page }) => {
  await page.clock.install();
  const { ws, line } = await far(page, "theirs 901"), now = () => cells(ws, 901, 1), asked: string[] = [];
  page.on("dialog", (d) => { asked.push(d.type()); void d.dismiss(); });
  const toList = () => menuCommand(page, "File", "All workbooks"), gone = () => page.waitForURL((u) => !u.pathname.startsWith("/w/"));
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await expect(question(page, why("B901"))).toBeVisible();
  line.release();
  if (stays) {
    // The browser asks before the page is closed or read again,
    await page.evaluate(() => { location.reload(); });
    await expect.poll(() => asked).toEqual(["beforeunload"]);
  }
  // and the page asks on the way to the list of workbooks.
  await toList();
  const leave = page.getByRole("alertdialog", { name: "Leave without this entry?" });
  await expect(leave).toContainText("“mine” in Plan!B901 was not saved");
  await leave.getByRole("button", { name: stays ? "Cancel" : "Leave anyway" }).click();
  if (!stays) {
    await gone();
    expect(await now()).toEqual(["theirs 901"]);
    return;
  }
  // The question goes by itself, and the value does not.
  await page.clock.fastForward(60_000);
  await correct(page, "Plan!B901", "mine");
  await expect.poll(now).toEqual(["mine"]);
  // Nothing waits any more, so nothing is asked.
  await toList();
  await gone();
  expect(asked).toEqual(["beforeunload"]);
});

// ------------------------------------------------------------------ Undo, before the person knows that an entry was refused

/** The message of an Undo or a Redo, whatever became of it. */
const flipped = (page: Page) => page.locator(".toast").filter({ hasText: /undone|redone/i });
const UNDO = "ControlOrMeta+z", REDO = "ControlOrMeta+Shift+z";

// Undo is for what was entered just before it. When that is refused it is not there, and nothing older goes in its place.
// The cell C2 gets a value first. Then something is entered in B901, which is not empty, and nobody saw that.
for (const [what, op, entry, act, undo, setUp] of [
  ["a typed value", "sheet_set", "one", (page) => type(page, "one"), (page) => page.keyboard.press(UNDO), "a cell"],
  ["a typed value, in the menu", "sheet_set", "one", (page) => type(page, "one"), (page) => menuCommand(page, "Edit", /^Undo/), "a cell"],
  ["Delete", "sheet_set", null, (page) => page.keyboard.press("Delete"), (page) => page.keyboard.press(UNDO), "a cell"],
  ["a typed value of a record", "edit", "one", (page) => type(page, "one"), (page) => page.keyboard.press(UNDO), "a record"],
] as [string, string, string | null, Act, Act, string][]) test(`Undo chosen while ${what} is being saved, which is refused then: what this person entered before that stays`, async ({ page }) => {
  let line: Line, before: () => Promise<unknown[]>, there: () => Promise<unknown[]>;
  if (setUp === "a cell") {
    const all = await far(page, "theirs 901");
    line = all.line; before = () => cells(all.ws, 2, 1, { column: C }); there = () => cells(all.ws, 901, 1);
  } else {
    const all = await big(page);
    line = all.line; before = () => all.records(2, 1, NOTE); there = () => all.records(901, 1, CITY);
  }
  await goToCell(page, "C2");
  await type(page, "keep");
  await expect.poll(before).toEqual(["keep"]);
  await expect(status(page)).toHaveText("Saved");
  await goToCell(page, "B901");
  await unread(page, "B901");
  line.intercept(op);
  await act(page);
  await expect.poll(() => line.caught?.op).toBe(op);
  await undo(page);
  line.pass();
  await expect(flipped(page)).toBeVisible();
  expect(await before()).toEqual(["keep"]);
  await expect(flipped(page)).toContainText("Nothing was undone");
  expect(await there()).toEqual(["theirs 901"]);
  if (entry) await expect(note(page)).toContainText(`B901, “${entry}”. Not saved: B901 is not empty`);
  line.release();
  // The person knows now, so the next Undo is for the step before.
  await page.keyboard.press(UNDO);
  await expect.poll(before).toEqual([null]);
});

for (const key of [UNDO, REDO]) test(`what is typed right after ${key === UNDO ? "an Undo" : "a Redo"} that does nothing, because the value before it was refused, is saved`, async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901");
  await goToCell(page, "B901");
  await unread(page, "B901");
  line.intercept("sheet_set");
  await type(page, "one");
  await expect.poll(() => line.caught?.op).toBe("sheet_set");
  await page.keyboard.press(key);
  await type(page, "next");
  line.pass();
  line.release();
  await expect.poll(() => cells(ws, 901, 2)).toEqual(["theirs 901", "next"]);
  await expect(note(page)).toContainText("B901, “one”. Not saved: B901 is not empty");
  expect((await errors(page)).filter((x) => !x.includes("B901 is not empty"))).toEqual([]);
});

test("Undo pressed twice while a typed value is being saved, which is refused then: the first is for that value, and the second takes back the one entered before it", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901"), before = () => cells(ws, 2, 2, { column: C });
  await goToCell(page, "C2");
  await type(page, "first");
  await type(page, "second");
  await expect.poll(before).toEqual(["first", "second"]);
  await expect(status(page)).toHaveText("Saved");
  await goToCell(page, "B901");
  await unread(page, "B901");
  line.intercept("sheet_set");
  await type(page, "one");
  await expect.poll(() => line.caught?.op).toBe("sheet_set");
  await page.keyboard.press(UNDO);
  await page.keyboard.press(UNDO);
  line.pass();
  line.release();
  // This key waits until the page is done with both.
  await page.keyboard.press("ArrowDown");
  await expect.poll(async () => [await selected(page).getAttribute("aria-label"), await before()]).toEqual(["B903: empty", ["first", null]]);
  expect(line.sent.filter((x) => x.op === "step_undo")).toHaveLength(1);
});

test("Redo pressed while a typed value is being saved, which is refused then: what this person took back before that stays away", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901"), before = () => cells(ws, 2, 1, { column: C });
  line.release();
  await goToCell(page, "C2");
  await type(page, "keep");
  await expect.poll(before).toEqual(["keep"]);
  await page.keyboard.press(UNDO);
  await expect.poll(before).toEqual([null]);
  await goToCell(page, "C2");
  await expect(selected(page)).toHaveAttribute("aria-label", "C2: empty");
  await expect(flipped(page)).toHaveCount(0);
  line.hold();
  await goToCell(page, "B901");
  await unread(page, "B901");
  line.intercept("sheet_set");
  await type(page, "one");
  await expect.poll(() => line.caught?.op).toBe("sheet_set");
  await page.keyboard.press(REDO);
  line.pass();
  await expect(flipped(page)).toBeVisible();
  expect(await before()).toEqual([null]);
  await expect(flipped(page)).toContainText("Nothing was redone");
  expect(await cells(ws, 901, 1)).toEqual(["theirs 901"]);
  await expect(note(page)).toContainText("B901, “one”. Not saved: B901 is not empty");
  line.release();
});

test("Undo pressed while a text is being saved that its column refuses then: the value entered before that stays", async ({ page }) => {
  const { line, now } = await costs(page);
  await type(page, "5");
  await expect.poll(now).toEqual([5, 20, 30]);
  await expect(status(page)).toHaveText("Saved");
  await page.keyboard.press("ArrowUp");
  line.intercept("edit");
  await type(page, "abc");
  await expect.poll(() => line.caught?.op).toBe("edit");
  await page.keyboard.press(UNDO);
  line.pass();
  await expect(flipped(page)).toBeVisible();
  expect(await now()).toEqual([5, 20, 30]);
  await expect(flipped(page)).toContainText("Nothing was undone");
});

// What was saved is taken back as ever.
for (const both of [false, true]) test(`Undo pressed while ${both ? "two values are being saved, of which the first is refused, takes back the second" : "a value is being saved takes back that one"}, and nothing else`, async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901");
  const now = async () => [...await cells(ws, 2, 1, { column: C }), ...await cells(ws, 901, 1), ...await cells(ws, 901, 1, { column: D })];
  await goToCell(page, "C2");
  await type(page, "keep");
  await expect.poll(now).toEqual(["keep", "theirs 901", null]);
  await goToCell(page, both ? "B901" : "D901");
  await unread(page, both ? "B901" : "D901");
  line.intercept("sheet_set");
  if (both) {
    await type(page, "one");
    for (const key of ["ArrowUp", "ArrowRight", "ArrowRight"]) await page.keyboard.press(key);
  }
  await type(page, "two");
  await expect.poll(() => line.caught?.op).toBe("sheet_set");
  await page.keyboard.press(UNDO);
  line.pass();
  await expect(flipped(page)).toContainText("Edit undone");
  expect(line.sent.flatMap((x) => x.inputs ?? []).map((x) => x.value)).toEqual(both ? ["keep", "one", "two"] : ["keep", "two"]);
  expect(await now()).toEqual(["keep", "theirs 901", null]);
  if (both) await expect(note(page)).toContainText("Plan!B901, “one”. Not saved: B901 is not empty");
  line.release();
});

// ------------------------------------------------------------------ cells that the page reads only when somebody goes there

/** Plan is 3,000 rows long, and somebody else filled the cells from B901 down with `values`. The page reads them only
 *  when the test lets it. */
async function far(page: Page, ...values: (string | null)[]) {
  const all = await start(page, async (ws) => {
    await put(ws, 1, ["1"]);
    await put(ws, 3000, ["last"]);
    if (values.length) await put(ws, 901, values);
  });
  all.line.hold();
  return all;
}

const CITY = 1, NOTE = 2;
const BIG = "SELECT i AS id, 'theirs ' || (i + 1) AS city, CAST(NULL AS VARCHAR) AS note FROM range(1, 3001) r(i) ORDER BY i";
/** The Table big is open: 3,000 records, each with somebody else's city and an empty note. Only the first ones are read. */
async function big(page: Page) {
  const all = await start(page, (ws) => ws.call("create_table_from_query", { name: "big", sql: BIG })), table = await recordsOf(all.ws, "big");
  await tab(page, "big").click();
  await expect(bar(page)).toHaveValue("1");
  all.line.hold();
  return { ...all, ...table };
}

test("after Overwrite the keyboard is back in the grid", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901", "theirs 902");
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await overwrite(page);
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["mine"]);
  line.release();
  await expect(selected(page)).toHaveAttribute("aria-label", "B902: theirs 902");
  await type(page, "next");
  await expect.poll(() => cells(ws, 901, 2)).toEqual(["mine", "next"]);
});

test("after Overwrite of a paste and of a fill the keyboard is back in the grid, also when the button was pressed with a key", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901", "theirs 902", "theirs 903"), now = () => cells(ws, 901, 3), grid = page.locator(".grid-host");
  await goToCell(page, "B901");
  await paste(page, "1\n2");
  await expect(question(page)).toContainText("Nothing was pasted. B901 and B902 are not empty");
  await overwrite(page);
  await expect(page.locator(".toast", { hasText: "Pasted 2 cells" })).toBeVisible();
  await expect(grid).toBeFocused();
  await type(page, "mine");
  await expect.poll(now).toEqual(["mine", "2", "theirs 903"]);
  await goToCell(page, "B902:B903");
  await page.keyboard.press("ControlOrMeta+d");
  await expect(question(page)).toContainText("Nothing was filled. B903 is not empty");
  await question(page).getByRole("button", { name: "Overwrite" }).press("Enter");
  await expect.poll(now).toEqual(["mine", "2", "2"]);
  await expect(grid).toBeFocused();
  await type(page, "next");
  await expect.poll(now).toContain("next");
  line.release();
});

test("a paste over cells that were never read names those that are not empty, and Overwrite pastes", async ({ page }) => {
  const { ws, line } = await far(page, null, "theirs 902", "theirs 903");
  await goToCell(page, "B901");
  await paste(page, "1\n2\n3");
  await expect(question(page)).toContainText("Nothing was pasted. B902 and B903 are not empty: you or someone else changed them before they were on the screen.");
  expect(await cells(ws, 901, 3)).toEqual([null, "theirs 902", "theirs 903"]);
  await overwrite(page);
  await expect.poll(() => cells(ws, 901, 3)).toEqual(["1", "2", "3"]);
  await expect(page.locator(".toast", { hasText: "Pasted 3 cells" })).toBeVisible();
  // The person knows what they pasted.
  await goToCell(page, "B901");
  await type(page, "mine");
  await expect.poll(() => cells(ws, 901, 3)).toEqual(["mine", "2", "3"]);
  line.release();
  await expect(status(page)).toHaveText("Saved");
  await expect(question(page)).toHaveCount(0);
});

test("a long paste into cells that were never read asks when something is there", async ({ page }) => {
  const { ws, line } = await far(page, null, "theirs 902");
  await goToCell(page, "B901");
  await paste(page, Array.from({ length: 150 }, (_, i) => String(i + 1)).join("\n"));
  await expect(question(page)).toContainText("Nothing was pasted. B902 is not empty");
  expect(await cells(ws, 901, 3)).toEqual([null, "theirs 902", null]);
  await overwrite(page);
  await expect.poll(() => cells(ws, 901, 150)).toEqual(Array.from({ length: 150 }, (_, i) => String(i + 1)));
  line.release();
});

test("Delete on cells that were never read names three of them, and Overwrite clears all", async ({ page }) => {
  const { ws, line } = await far(page, "a", "b", "c", "d", "e");
  await goToCell(page, "B901");
  for (let i = 0; i < 4; i++) await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Delete");
  await expect(question(page)).toContainText("B901, B902, B903 and 2 more are not empty: you or someone else changed them before they were on the screen; nothing was changed");
  await expect(question(page)).toContainText("Refreshed to show what is there.");
  expect(await cells(ws, 901, 5)).toEqual(["a", "b", "c", "d", "e"]);
  await overwrite(page);
  await expect.poll(() => cells(ws, 901, 5)).toEqual([null, null, null, null, null]);
  line.release();
});

test("a fill down over cells that were never read asks when something is in them, and not when they are empty", async ({ page }) => {
  const { ws, line } = await far(page, "a", null, "theirs 903");
  await goToCell(page, "B901");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("ControlOrMeta+d");
  await expect.poll(() => cells(ws, 901, 3)).toEqual(["a", "a", "theirs 903"]);
  expect(await errors(page)).toEqual([]);
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("ControlOrMeta+d");
  await expect(question(page)).toContainText("Nothing was filled. B903 is not empty: you or someone else changed it before it was on the screen.");
  expect(await cells(ws, 901, 3)).toEqual(["a", "a", "theirs 903"]);
  await overwrite(page);
  await expect.poll(() => cells(ws, 901, 3)).toEqual(["a", "a", "a"]);
  line.release();
  await expect(selected(page)).toHaveAttribute("aria-label", /^B90\d: a$/);
});

test("a fill to the right over a cell that was never read asks first", async ({ page }) => {
  const { ws, line } = await far(page, "a");
  await put(ws, 901, ["theirs"], { column: C });
  await goToCell(page, "B901");
  await page.keyboard.press("Shift+ArrowRight");
  await page.keyboard.press("ControlOrMeta+r");
  await expect(question(page)).toContainText("Nothing was filled. C901 is not empty");
  expect(await cells(ws, 901, 1, { column: C })).toEqual(["theirs"]);
  line.release();
});

test("a fill down over records that were never read asks when something is in them, and not when they are empty", async ({ page }) => {
  const { line, records } = await big(page);
  await goToCell(page, "C901");
  await type(page, "n");
  await expect.poll(() => records(901, 3, NOTE)).toEqual(["n", null, null]);
  await goToCell(page, "C901");
  for (const key of ["Shift+ArrowDown", "Shift+ArrowDown", "ControlOrMeta+d"]) await page.keyboard.press(key);
  await expect.poll(() => records(901, 3, NOTE)).toEqual(["n", "n", "n"]);
  expect(await errors(page)).toEqual([]);
  await goToCell(page, "B901");
  for (const key of ["Shift+ArrowDown", "ControlOrMeta+d"]) await page.keyboard.press(key);
  await expect(question(page)).toContainText("Nothing was filled. B902 is not empty");
  expect(await records(901, 2, CITY)).toEqual(["theirs 901", "theirs 902"]);
  await overwrite(page);
  await expect.poll(() => records(901, 2, CITY)).toEqual(["theirs 901", "theirs 901"]);
  line.release();
});

test("a paste over records that were never read and the cells beside them asks first, and Overwrite pastes into both", async ({ page }) => {
  const { ws, line, records } = await big(page), { index } = await sheetOf(ws, "big"), beside = () => cells(ws, 901, 2, { sheet: index, column: D });
  await put(ws, 901, ["beside"], { sheet: index, column: D });
  await goToCell(page, "C901");
  await paste(page, "1\t2\n3\t4");
  await expect(question(page)).toContainText("D901 is not empty");
  expect([await records(901, 2, NOTE), await beside()]).toEqual([[null, null], ["beside", null]]);
  await overwrite(page);
  await expect.poll(async () => [await records(901, 2, NOTE), await beside()]).toEqual([["1", "3"], ["2", "4"]]);
  await expect(question(page)).toHaveCount(0);
  line.release();
});

test("copied cells, and cells that were cut, ask before they go over a cell that was never read", async ({ page }) => {
  const { ws, line } = await start(page, async (ws) => { await put(ws, 1, ["src"], { column: A }); await put(ws, 901, ["theirs 901"]); });
  line.hold();
  await page.keyboard.press("ControlOrMeta+c");
  await expect(page.locator(".toast", { hasText: "Copied 1 cell" })).toBeVisible();
  await goToCell(page, "B901");
  await paste(page, "src");
  await expect(question(page)).toContainText("Nothing was pasted. B901 is not empty");
  expect(await cells(ws, 901, 1)).toEqual(["theirs 901"]);
  await overwrite(page);
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["src"]);
  await put(ws, 901, ["theirs again"]);
  await goToCell(page, "A1");
  await page.keyboard.press("ControlOrMeta+x");
  await expect(page.locator(".toast", { hasText: "Cut." })).toBeVisible();
  await goToCell(page, "B901");
  await paste(page, "src");
  await expect(question(page)).toContainText("Nothing was moved. B901 is not empty");
  expect([await cells(ws, 901, 1), await cells(ws, 1, 1, { column: A })]).toEqual([["theirs again"], ["src"]]);
  await overwrite(page);
  await expect.poll(async () => [await cells(ws, 901, 1), await cells(ws, 1, 1, { column: A })]).toEqual([["src"], [null]]);
  line.release();
});

test("the time of day asks before it goes over a cell that was never read, and goes into that cell, also when the person went on", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901"), TIME = expect.stringMatching(/^\d\d:\d\d$/);
  await goToCell(page, "B901");
  await page.keyboard.press("ControlOrMeta+Shift+;");
  await expect(question(page)).toContainText("Nothing was entered. B901 is not empty");
  expect(await cells(ws, 901, 1)).toEqual(["theirs 901"]);
  await page.keyboard.press("ArrowDown");
  await overwrite(page);
  await expect.poll(() => cells(ws, 901, 2)).toEqual([TIME, null]);
  // Nothing is in this one.
  await goToCell(page, "B903");
  await page.keyboard.press("ControlOrMeta+Shift+;");
  await expect.poll(() => cells(ws, 903, 1)).toEqual([TIME]);
  await expect(question(page)).toHaveCount(0);
  line.release();
});

test("the date of today asks before it goes over a cell that was never read", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901");
  await goToCell(page, "B901");
  await page.keyboard.press("ControlOrMeta+;");
  await expect(question(page)).toContainText("B901 is not empty");
  expect(await cells(ws, 901, 1)).toEqual(["theirs 901"]);
  line.release();
});

// A selection that is larger than the screen is meant as it is, whatever is in it.
for (const [what, key, left] of [
  ["Delete", "Delete", null],
  ["a fill down", "ControlOrMeta+d", "1"],
] as const) test(`${what} on a whole column goes over cells that were never read, and asks nothing`, async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901");
  line.release();
  await goToCell(page, "B1");
  await expect(bar(page)).toHaveValue("1");
  // To B901, and to B3000.
  for (let i = 0; i < 2; i++) await page.keyboard.press("ControlOrMeta+Shift+ArrowDown");
  await page.keyboard.press(key);
  await expect.poll(async () => [await cells(ws, 1, 1), await cells(ws, 901, 1), await cells(ws, 3000, 1)]).toEqual([[left], [left], [left]]);
  expect(await errors(page)).toEqual([]);
});

// ------------------------------------------------------------------ what the person knows asks nothing

test("what this person entered in a cell that was never read is replaced without a question, what somebody else entered since is not", async ({ page }) => {
  const { ws, line } = await far(page);
  await goToCell(page, "B901");
  await type(page, "one");
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["one"]);
  await awayAndBack(page);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "two");
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["two"]);
  // And once more, over that.
  await goToCell(page, "B901");
  await type(page, "three");
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["three"]);
  expect(await errors(page)).toEqual([]);
  await put(ws, 901, ["theirs"]);
  await awayAndBack(page);
  await goToCell(page, "B901");
  await type(page, "four");
  await expect(question(page)).toContainText("omeone else changed");
  expect(await cells(ws, 901, 1)).toEqual(["theirs"]);
  await overwrite(page);
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["four"]);
  line.release();
});

test("what this person entered in a record that was never read is replaced without a question, what somebody else entered since is not", async ({ page }) => {
  const { ws, line, view_id, records } = await big(page), noteOf = () => records(901, 1, NOTE);
  await goToCell(page, "C901");
  await type(page, "one");
  await expect.poll(noteOf).toEqual(["one"]);
  await awayAndBack(page, "big");
  await goToCell(page, "C901");
  await unread(page, "C901");
  await type(page, "two");
  await expect.poll(noteOf).toEqual(["two"]);
  expect(await errors(page)).toEqual([]);
  await ws.call("edit", { view_id, edits: [{ row: 899, column: "note", value: "theirs" }] });
  await awayAndBack(page, "big");
  await goToCell(page, "C901");
  await type(page, "three");
  await expect(question(page)).toContainText("omeone else changed");
  expect(await noteOf()).toEqual(["theirs"]);
  await overwrite(page);
  await expect.poll(noteOf).toEqual(["three"]);
  line.release();
});

test("what this person pasted into cells that were never read is replaced without a question, by typing and by another paste", async ({ page }) => {
  const { ws, line } = await far(page);
  await goToCell(page, "B901");
  await paste(page, "1\n2\n3");
  await type(page, "over");
  await expect.poll(() => cells(ws, 901, 3)).toEqual(["over", "2", "3"]);
  await awayAndBack(page);
  await goToCell(page, "B902");
  await type(page, "x");
  await expect.poll(() => cells(ws, 901, 3)).toEqual(["over", "x", "3"]);
  await goToCell(page, "B901");
  await paste(page, "7\n8\n9");
  await expect.poll(() => cells(ws, 901, 3)).toEqual(["7", "8", "9"]);
  expect(await errors(page)).toEqual([]);
  line.release();
});

test("an own entry that was undone from another sheet is replaced without a question, before its cell is read again", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => put(ws, 2, ["40"]));
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("40");
  await type(page, "41");
  await expect.poll(() => cells(ws, 2, 1)).toEqual(["41"]);
  await undoFromOther(page, line);
  expect(await cells(ws, 2, 1)).toEqual(["40"]);
  await goToCell(page, "B2");
  await unread(page, "B2");
  await type(page, "42");
  await expect.poll(() => cells(ws, 2, 1)).toEqual(["42"]);
  expect(await errors(page)).toEqual([]);
  line.release();
});

test("somebody else's change of another cell, or of a format, is no reason to ask", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => put(ws, 2, ["40", "2027-01-05", "=B2*2"]));
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("40");
  await tab(page, "Other").click();
  await expect(open(page)).toHaveText("Other");
  await ws.call("sheet_style", { sheet: 0, area: { row: 0, column: 0, rows: 10, columns: 5 }, style: { num_fmt: "$#,##0.00" } });
  await put(ws, 8, ["other"], { column: D });
  line.hold();
  await tab(page, "Plan").click();
  for (const [row, value] of [[2, "50"], [3, "60"], [4, "70"]] as const) {
    await goToCell(page, `B${row}`);
    await unread(page, `B${row}`);
    await type(page, value);
    await expect.poll(async () => (await cells(ws, row, 1))[0]).toContain(value);
  }
  expect(await errors(page)).toEqual([]);
  line.release();
});

test("a copy of a sheet, and a sheet that was turned into a table, hold what the person knows", async ({ page }) => {
  const { ws, line } = await start(page, async (ws) => { await put(ws, 1, ["name", "a", "b", "c"], { column: A }); await put(ws, 1, ["n", "1", "2", "3"]); });
  await goToCell(page, "A3");
  await expect(bar(page)).toHaveValue("b");
  line.hold();
  await menuCommand(page, "Sheet", "Duplicate sheet");
  await expect(open(page)).not.toHaveText("Plan");
  const { index } = await sheetOf(ws, (await open(page).textContent())!);
  await goToCell(page, "A3");
  await unread(page, "A3");
  await type(page, "mine");
  await expect.poll(() => cells(ws, 2, 3, { sheet: index, column: A })).toEqual(["a", "mine", "c"]);
  await tab(page, "Plan").click();
  await menuCommand(page, "Sheet", "Turn sheet into a table");
  await expect(page.locator(".toast", { hasText: "Created table" })).toBeVisible();
  await goToCell(page, "A3");
  await type(page, "over");
  const { tables } = await sheetOf(ws, (await open(page).textContent())!), { records } = await recordsOf(ws, tables![0].name);
  await expect.poll(() => records(2, 3, A)).toEqual(["a", "over", "c"]);
  expect(await errors(page)).toEqual([]);
  line.release();
});

test("what somebody else changed in a copy of a sheet, before this page read it, is asked about", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => put(ws, 3, ["b"], { column: A }));
  await goToCell(page, "A3");
  await expect(bar(page)).toHaveValue("b");
  line.hold();
  await menuCommand(page, "Sheet", "Duplicate sheet");
  await expect(open(page)).not.toHaveText("Plan");
  const { index } = await sheetOf(ws, (await open(page).textContent())!);
  await put(ws, 3, ["theirs"], { sheet: index, column: A });
  await goToCell(page, "A3");
  await unread(page, "A3");
  await type(page, "mine");
  await expect(question(page)).toContainText("omeone else changed");
  expect(await cells(ws, 3, 1, { sheet: index, column: A })).toEqual(["theirs"]);
  line.release();
});

// ------------------------------------------------------------------ what was read, and is somewhere else now

/** The value is not stored, and not lost. The page asks, or when it did not hear yet how the cells lie, it says so and
 *  keeps the value. */
const refused = (page: Page, cell: string) => expect(page.locator("body")).toContainText(
  new RegExp(`${cell} is not empty|Not saved: rows, columns or cells of the sheet were added, deleted or moved`), { useInnerText: true });

test("own rows put in above are no reason to ask once the cells were read again; a row that somebody else puts in lets nothing be replaced", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => put(ws, 1, Array.from({ length: 40 }, (_, i) => `v${i + 1}`)));
  await goToCell(page, "B5");
  await expect(bar(page)).toHaveValue("v5");
  await page.keyboard.press("Shift+F10");
  await (await menuItem(page, /^Insert .*row above/)).first().click();
  await expect.poll(() => cells(ws, 5, 2)).toEqual([null, "v5"]);
  await goToCell(page, "B24");
  await expect(bar(page)).toHaveValue("v23");
  line.hold();
  await awayAndBack(page);
  await unread(page, "B24");
  await type(page, "mine");
  await expect.poll(() => cells(ws, 24, 1)).toEqual(["mine"]);
  expect(await errors(page)).toEqual([]);
  await tab(page, "Other").click();
  await expect(open(page)).toHaveText("Other");
  await ws.call("sheet_insert_rows", { sheet: 0, at: 0, count: 1, layout: (await sheetOf(ws, "Plan")).layout });
  await tab(page, "Plan").click();
  await goToCell(page, "B30");
  await unread(page, "B30");
  await type(page, "mine");
  await refused(page, "B30");
  expect(await cells(ws, 30, 1)).toEqual(["v28"]);
  line.release();
});

test("typing into the empty row that this person just put in asks nothing, before it is read", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => put(ws, 1, Array.from({ length: 20 }, (_, i) => `v${i + 1}`))), now = () => cells(ws, 4, 3);
  await goToCell(page, "B5");
  await expect(bar(page)).toHaveValue("v5");
  line.hold();
  await page.keyboard.press("Shift+F10");
  await (await menuItem(page, /^Insert .*row above/)).first().click();
  await expect.poll(now).toEqual(["v4", null, "v5"]);
  await expect(status(page)).toHaveText("Saved");
  await awayAndBack(page);
  await goToCell(page, "B5");
  await unread(page, "B5");
  await type(page, "mine");
  await expect.poll(now).toEqual(["v4", "mine", "v5"]);
  expect(await errors(page)).toEqual([]);
  line.release();
});

test("typing where a cell was that this person cut and put elsewhere asks nothing, before it is read", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => put(ws, 2, ["moved", "stays"])), now = () => cells(ws, 2, 2);
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("moved");
  await page.keyboard.press("ControlOrMeta+x");
  await expect(page.locator(".toast", { hasText: "Cut." })).toBeVisible();
  await goToCell(page, "D2");
  await expect(selected(page)).toHaveAttribute("aria-label", "D2: empty");
  line.hold();
  await paste(page, "moved");
  await expect.poll(() => cells(ws, 2, 1, { column: D })).toEqual(["moved"]);
  expect(await now()).toEqual([null, "stays"]);
  await expect(status(page)).toHaveText("Saved");
  await awayAndBack(page);
  await goToCell(page, "B2");
  await unread(page, "B2");
  await type(page, "mine");
  await expect.poll(now).toEqual(["mine", "stays"]);
  expect(await errors(page)).toEqual([]);
  line.release();
});

for (const who of ["this person", "somebody else"]) test(`cells that were read, and were moved by ${who} since, are not replaced without a word`, async ({ page }) => {
  const moved = [null, "a", "b", "c", "d"];
  const { ws, line } = await start(page, async (ws) => { await put(ws, 500, ["mark"]); await put(ws, 901, ["a", "b", "c", "d"]); });
  await goToCell(page, "B903");
  await expect(bar(page)).toHaveValue("c");
  await goToCell(page, "B500");
  await expect(selected(page)).toHaveAttribute("aria-label", "B500: mark");
  if (who === "this person") {
    await page.keyboard.press("Shift+F10");
    await (await menuItem(page, /^Insert .*row above/)).first().click();
  } else {
    await tab(page, "Other").click();
    await expect(open(page)).toHaveText("Other");
    await ws.call("sheet_insert_rows", { sheet: 0, at: 499, count: 1, layout: (await sheetOf(ws, "Plan")).layout });
    await tab(page, "Plan").click();
  }
  // The page has read here that the mark is one row further down. It did not read the cells at B903 again.
  await expect(selected(page)).toHaveAttribute("aria-label", "B500: empty");
  await expect.poll(() => cells(ws, 901, 5)).toEqual(moved);
  await awayAndBack(page);
  await expect(selected(page)).toHaveAttribute("aria-label", "B500: empty");
  line.hold();
  await goToCell(page, "B903");
  await unread(page, "B903");
  await type(page, "mine");
  await refused(page, "B903");
  expect(await cells(ws, 901, 5)).toEqual(moved);
  if (who === "this person") {
    await expect(question(page)).toContainText("B903 is not empty: you or someone else changed it before it was on the screen; nothing was changed. Refreshed to show what is there.");
    await overwrite(page);
    await expect.poll(() => cells(ws, 901, 5)).toEqual([null, "a", "mine", "c", "d"]);
  }
  line.release();
});

/** A1:A300 is copied, and B1 is selected. B252 holds what somebody else entered, and was not on the screen. */
async function copiedColumn(page: Page) {
  const all = await start(page, async (ws) => { await put(ws, 1, ["a"], { column: A }); await put(ws, 400, ["end"], { column: A }); await put(ws, 252, ["theirs"]); });
  await goToCell(page, "A1:A300");
  await page.keyboard.press("ControlOrMeta+c");
  await expect(page.locator(".toast", { hasText: "Copied 300 cells" })).toBeVisible();
  await goToCell(page, "B1");
  return all;
}
const formatsOnly = async (page: Page) => { await page.keyboard.press("ControlOrMeta+Alt+v"); await (await menuItem(page, /^Formats only/)).first().click(); };

test("a paste of formats alone does not make the values known that it goes over", async ({ page }) => {
  const { ws, line } = await copiedColumn(page);
  await formatsOnly(page);
  await expect(page.locator(".toast", { hasText: "Pasted 300 cells" })).toBeVisible();
  line.hold();
  await goToCell(page, "B252");
  await unread(page, "B252");
  await type(page, "mine");
  await expect(question(page)).toContainText("B252 is not empty");
  expect(await cells(ws, 252, 1)).toEqual(["theirs"]);
  line.release();
});

test("a value typed over a cell that nobody saw, while formats alone are on their way to it, waits for them and asks", async ({ page }) => {
  const { ws, line } = await copiedColumn(page);
  line.hold();
  line.intercept("sheet_paste");
  await formatsOnly(page);
  await expect.poll(() => line.caught?.op).toBe("sheet_paste");
  await goToCell(page, "B252");
  await unread(page, "B252");
  await type(page, "mine");
  await expect(selected(page)).toHaveAttribute("aria-label", /^B253\b/);
  expect(line.sent).toEqual([]);
  line.pass();
  await expect(question(page)).toContainText("B252 is not empty");
  expect(await cells(ws, 252, 1)).toEqual(["theirs"]);
  line.release();
});

test("a value typed over a cell that was read, while formats alone are on their way to it, is saved, also when they write the cell in another way", async ({ page }) => {
  // D2 tells what B2 holds, however that is written.
  const { ws, line } = await start(page, async (ws) => { await put(ws, 1, ["2026-12-24"], { column: A }); await put(ws, 2, ["46000"]); await put(ws, 2, ["=B2=45"], { column: D }); });
  await page.keyboard.press("ControlOrMeta+c");
  await expect(page.locator(".toast", { hasText: "Copied 1 cell" })).toBeVisible();
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("46000");
  line.intercept("sheet_paste");
  await formatsOnly(page);
  await expect.poll(() => line.caught?.op).toBe("sheet_paste");
  await type(page, "45");
  line.pass();
  await expect.poll(() => cells(ws, 2, 1, { column: D })).toEqual(["TRUE"]);
  await expect(status(page)).toHaveText("Saved");
  expect(await errors(page)).toEqual([]);
  await expect(note(page)).toBeHidden();
});

test("the Undo of a format makes no cell known, and is no reason to ask: a cell that nobody saw asks, one that was read does not", async ({ page }) => {
  const { ws, line } = await start(page, async (ws) => { await put(ws, 1, ["1"]); await put(ws, 252, ["46000"]); await put(ws, 901, ["theirs 901"]); await put(ws, 3000, ["last"]); });
  await goToCell(page, "B1:B1000");
  await expect(bar(page)).toHaveValue("1");
  await menuCommand(page, "Format", "Date: 2026-11-01");
  await expect.poll(() => cells(ws, 252, 1)).toEqual(["2025-12-09"]);
  await goToCell(page, "B252");
  await expect(selected(page)).toHaveAttribute("aria-label", "B252: 2025-12-09");
  await undoFromOther(page, line);
  expect(await cells(ws, 252, 1)).toEqual(["46000"]);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await expect(question(page)).toContainText("B901 is not empty");
  expect(await cells(ws, 901, 1)).toEqual(["theirs 901"]);
  await question(page).getByRole("button", { name: "Close" }).click();
  // The person saw this one. It holds the same number, though it is written in another way again.
  await goToCell(page, "B252");
  await unread(page, "B252");
  await type(page, "45");
  await expect.poll(() => cells(ws, 252, 1)).toEqual(["45"]);
  await expect(question(page)).toHaveCount(0);
  line.release();
});

test("what the Undo of an own paste brought back is not replaced without a question before it was on the screen", async ({ page }) => {
  const { ws, line } = await start(page, (ws) => put(ws, 252, ["theirs"]));
  await goToCell(page, "B1");
  // Far below the screen it goes over what is there.
  await paste(page, Array.from({ length: 300 }, (_, i) => `p${i + 1}`).join("\n"));
  await expect(selected(page)).toHaveAttribute("aria-label", "B1: p1");
  await expect.poll(() => cells(ws, 252, 1)).toEqual(["p252"]);
  await page.keyboard.press("ControlOrMeta+z");
  await expect(selected(page)).toHaveAttribute("aria-label", "B1: empty");
  expect(await cells(ws, 252, 1)).toEqual(["theirs"]);
  line.hold();
  await awayAndBack(page);
  await goToCell(page, "B252");
  await unread(page, "B252");
  await type(page, "mine");
  await expect(question(page)).toContainText("B252 is not empty");
  expect(await cells(ws, 252, 1)).toEqual(["theirs"]);
  line.release();
});

test("somebody else's value that was replaced with Overwrite, and is back after an Undo, is asked about again", async ({ page }) => {
  const { ws, line } = await far(page, "theirs 901"), now = () => cells(ws, 901, 1);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await overwrite(page);
  await expect.poll(now).toEqual(["mine"]);
  await undoFromOther(page, line);
  expect(await now()).toEqual(["theirs 901"]);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "again");
  await expect(question(page)).toContainText("B901 is not empty");
  expect(await now()).toEqual(["theirs 901"]);
  await overwrite(page);
  await expect.poll(now).toEqual(["again"]);
  line.release();
});

test("two own values in a cell that was never read, and the second is undone: the next one asks, as the page cannot tell whose value is back", async ({ page }) => {
  const { ws, line } = await far(page), now = () => cells(ws, 901, 1);
  for (const value of ["one", "two"]) {
    await goToCell(page, "B901");
    await type(page, value);
    await expect.poll(now).toEqual([value]);
  }
  await undoFromOther(page, line);
  expect(await now()).toEqual(["one"]);
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "three");
  await expect(question(page)).toContainText("B901 is not empty");
  expect(await now()).toEqual(["one"]);
  await overwrite(page);
  await expect.poll(now).toEqual(["three"]);
  line.release();
});

test("a change that this person made in another window is undone here, and made again: what comes into the cell is asked about each time", async ({ page }) => {
  const { ws, line } = await start(page, async (ws) => { await put(ws, 252, ["old"]); await put(ws, 252, ["new"]); }), now = () => cells(ws, 252, 1);
  await goToCell(page, "B252");
  await expect(bar(page)).toHaveValue("new");
  for (const [key, back] of [["ControlOrMeta+z", "old"], ["ControlOrMeta+Shift+z", "new"]]) {
    await undoFromOther(page, line, key);
    expect(await now()).toEqual([back]);
    await goToCell(page, "B252");
    await unread(page, "B252");
    await type(page, "mine");
    await expect(question(page)).toContainText("B252 is not empty");
    expect(await now()).toEqual([back]);
    await question(page).getByRole("button", { name: "Close" }).click();
    // Once it was on the screen the person knows it.
    line.release();
    await goToCell(page, "B252");
    await expect(bar(page)).toHaveValue(back);
  }
});

const UNSORTED = ["v1", "v2", "v3", "v4", "v5"], SORTED = ["v5", "v4", "v3", "v2", "v1"];
/** B1:B5 of Plan holds `UNSORTED`, and after `sort`, which the person chooses in the menu, `SORTED`. */
async function toSort(page: Page) {
  const all = await start(page, async (ws) => { await put(ws, 1, ["5", "4", "3", "2", "1"], { column: A }); await put(ws, 1, UNSORTED); }), now = () => cells(all.ws, 1, 5);
  await goToCell(page, "A1:B5");
  await expect(bar(page)).toHaveValue("5");
  await page.keyboard.press("Shift+F10");
  await page.getByRole("menuitem", { name: "Sort", exact: true }).first().press("ArrowRight");
  return { ...all, now, sort: async () => {
    await (await menuItem(page, /^Sort rows by A, A to Z/)).first().click();
    await expect.poll(now).toEqual(SORTED);
  } };
}

test("what an own sort put into a cell is not replaced without a question before it was on the screen", async ({ page }) => {
  const { line, now, sort } = await toSort(page);
  line.hold();
  await sort();
  await awayAndBack(page);
  await goToCell(page, "B2");
  await unread(page, "B2");
  await type(page, "mine");
  await expect(question(page)).toContainText("B2 is not empty");
  expect(await now()).toEqual(SORTED);
  line.release();
});

test("what the Undo of an own sort brought back is not replaced without a question before it was on the screen", async ({ page }) => {
  const { line, now, sort } = await toSort(page);
  await sort();
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("v4");
  await undoFromOther(page, line);
  expect(await now()).toEqual(UNSORTED);
  await goToCell(page, "B2");
  await unread(page, "B2");
  await type(page, "mine");
  await expect(question(page)).toContainText("B2 is not empty");
  expect(await now()).toEqual(UNSORTED);
  line.release();
});

test("what an own removal of duplicates moved into a cell is not replaced without a question before it was on the screen", async ({ page }) => {
  const rows = Array.from({ length: 600 }, (_, i) => i + 1);
  // The first two rows have the same key.
  const { ws, line } = await start(page, async (ws) => { await put(ws, 1, rows.map((n) => String(Math.max(n, 2))), { column: A }); await put(ws, 1, rows.map((n) => `v${n}`)); });
  await goToCell(page, "B352");
  await expect(bar(page)).toHaveValue("v352");
  await goToCell(page, "A1:B600");
  await expect(bar(page)).toHaveValue("2");
  await menuCommand(page, "Data", /^Remove duplicates/);
  const dialog = page.getByRole("dialog", { name: "Remove duplicates" });
  await dialog.getByRole("checkbox", { name: "Column B" }).uncheck();
  await dialog.getByRole("button", { name: "Remove 1 row" }).click();
  await expect(dialog).toBeHidden();
  // The page has read again what is on the screen. B352 is not.
  expect(await cells(ws, 352, 1)).toEqual(["v353"]);
  line.hold();
  await awayAndBack(page);
  await goToCell(page, "B352");
  await unread(page, "B352");
  await type(page, "mine");
  await expect(question(page)).toContainText("B352 is not empty");
  expect(await cells(ws, 352, 1)).toEqual(["v353"]);
  line.release();
});

// ------------------------------------------------------------------ without a connection

/** The questions so far, also those that are gone. Without a connection there are other messages too. */
const questions = async (page: Page) => (await errors(page)).filter((x) => x.includes("Overwrite"));

test("the connection ends while the page looks who changed a cell: the entry is saved later, and asks nothing", async ({ page }) => {
  const { ws, line } = await far(page);
  await goToCell(page, "B901");
  await type(page, "one");
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["one"]);
  await awayAndBack(page);
  await goToCell(page, "B901");
  await unread(page, "B901");
  line.intercept("area_read");
  await type(page, "two");
  await expect.poll(() => line.caught?.op).toBe("area_read");
  line.down = true;
  line.cut();
  await expect(status(page)).toHaveText(/^Not saved/);
  expect(await cells(ws, 901, 1)).toEqual(["one"]);
  line.down = false;
  await goOn(page);
  await expect.poll(() => cells(ws, 901, 1)).toEqual(["two"]);
  await expect(status(page)).toHaveText("Saved");
  expect(await questions(page)).toEqual([]);
});

test("a paste without a connection over cells that were never read waits for it, and asks nothing when they are empty", async ({ page }) => {
  const { ws, line } = await far(page, null, null, "theirs 903");
  await goToCell(page, "B901");
  await unread(page, "B901");
  line.down = true;
  line.cut();
  await expect(status(page)).not.toHaveText("Saved");
  await paste(page, "1\n2");
  await expect(status(page)).toHaveText(/^Not saved/);
  line.down = false;
  await goOn(page);
  await expect.poll(() => cells(ws, 901, 3)).toEqual(["1", "2", "theirs 903"]);
  await expect(status(page)).toHaveText("Saved");
  expect(await questions(page)).toEqual([]);
});

// ------------------------------------------------------------------ a connected table

/** The Table big as one that is connected to a source, and keeps what is typed until it is sent there. Row 3 has such a
 *  change: "waits", over the "theirs 3" of the source.
 *  This is a stand-in. The server has an ordinary Table, and the line says in its place that it is connected, what its
 *  source has, and what waits. An entry is compared as the real server does it: with what waits in the cell, or else
 *  with what was read from the source. */
async function connectedTable(page: Page) {
  const line = new Line(), waits: object[] = [];
  line.retell = (said) => JSON.stringify(JSON.parse(said, (key, value) =>
    key === "source" && value?.read_only !== undefined ? { ...value, kind: "connected", read_only: true, write_back: true } : value === "waits" ? "theirs 3" : value));
  line.answers.source_drafts = () => ({ table: "big", link: "l1", cells: waits, inserts: [], deletes: [], rows: waits.length, conflicts: 0, digest: "d" });
  const { ws } = await start(page, async (ws) => {
    await ws.call("create_table_from_query", { name: "big", sql: BIG });
    const { view_id } = await recordsOf(ws, "big");
    await ws.call("edit", { view_id, edits: [{ row: 1, column: "city", value: "waits" }] });
    const [record] = (await ws.call("fetch", { view_id, row_start: 1, row_count: 1, column_count: 1 })).ids;
    waits.push({ record, column: "city", value: "waits", key: "id=2", before: "theirs 3", after: "waits" });
  }, line);
  const { records } = await recordsOf(ws, "big");
  await tab(page, "big").click();
  return {
    line, city: async (row: number) => (await records(row, 1, CITY))[0],
    /** What the page sent along with its entries: what it takes their cells to hold. */
    bases: () => line.sent.flatMap((x) => x.op === "edit" ? x.edits!.map((e) => e.base) : []),
  };
}

for (const [what, cell, holds] of [
  ["what was read from its source", "B2", "theirs 2"],
  ["what waits to be sent to its source", "B3", "waits"],
]) test(`a connected table: ${what} is known, and is replaced without a question`, async ({ page }) => {
  const { line, city, bases } = await connectedTable(page), row = Number(cell.slice(1));
  await goToCell(page, cell);
  await expect(bar(page)).toHaveValue(holds);
  line.hold();
  await awayAndBack(page, "big");
  await unread(page, cell);
  await type(page, "mine");
  await expect.poll(() => city(row)).toBe("mine");
  expect(bases()).toEqual([holds]);
  await expect(question(page)).toHaveCount(0);
  // Nobody saw this one.
  await goToCell(page, "B901");
  await unread(page, "B901");
  await type(page, "mine");
  await expect(question(page)).toContainText("B901 is not empty");
  expect(await city(901)).toBe("theirs 901");
  line.release();
});
