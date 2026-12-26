// The end of an entry: what was typed is taken with its cell at the key or the press that ends it, the
// keyboard goes on at once, and the save follows. So nothing that is typed next can join it, replace
// it or go to the wrong sheet, however slow the server answers.

import { expect, test, type Page } from "@playwright/test";
import { Server, goToCell, menuCommand, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
const connected: { close(): void }[] = [];
test.afterEach(() => { for (const ws of connected.splice(0)) ws.close(); });

const tab = (page: Page, name: string) => page.getByRole("tab", { name, exact: true });
const open = (page: Page) => page.locator('.tab[aria-selected="true"] .tab-name');
const bar = (page: Page) => page.locator(".formula-input");
const at = (page: Page) => page.locator(".cell-ref");
const editor = (page: Page) => page.locator(".grid-editor");
const problem = (page: Page) => page.locator(".formula-problem");
const errors = (page: Page) => page.locator(".toast-error");
const note = (page: Page) => page.locator(".entry-refused");
const UNFINISHED = /^Formula not saved: it ends at an open bracket\./;

/** A page on a workbook with the sheets `names`. Once `line.ms` is set, answers of the server come that
 *  much later; `line.out`: what the page sends gets there that much later. `line.before` is done before
 *  the server gets a message with that `op`. The answers to `line.hold` wait until `line.release()`.
 *  `line.done`: how many messages with an `op` were answered. */
type Line = { ms: number; out: number; before?: (op: string, m: Record<string, unknown>) => Promise<void>; hold?: string; release: () => void; done: Record<string, number> };
async function start(page: Page, ...names: string[]) {
  const wb = await server.createWorkbook("Entries"), ws = await server.connect(wb), line: Line = { ms: 0, out: 0, release: () => {}, done: {} };
  connected.push(ws);
  for (const name of names) await ws.call("sheet_create", { name });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    let last = Promise.resolve(), gone = Promise.resolve();
    const ops = new Map<number, string>(), held: (string | Buffer)[] = [];
    line.release = () => { line.hold = undefined; for (const m of held.splice(0)) client.send(m); };
    client.onMessage((m) => {
      const sent = JSON.parse(String(m)), { id, op } = sent;
      ops.set(id, op);
      const wait = line.out ? new Promise((r) => setTimeout(r, line.out)) : null;
      gone = gone.then(async () => { await wait; await line.before?.(op, sent); srv.send(JSON.stringify(sent)); });
    });
    srv.onMessage((m) => {
      const wait = line.ms ? new Promise((r) => setTimeout(r, line.ms)) : null, op = ops.get(JSON.parse(String(m)).id);
      if (op && op === line.hold) { held.push(m); return; }
      last = last.then(async () => { await wait; client.send(m); if (op) line.done[op] = (line.done[op] ?? 0) + 1; });
    });
  });
  if (process.env.LOGS) page.on("console", (m) => console.log(m.text()));
  await page.goto(`${server.url}/w/${wb}`);
  await expect(at(page)).toHaveText("A1");
  await expect(page.locator(".grid-host[role=grid], [role=grid]").first()).toBeFocused();
  return { wb, ws, line };
}
/** What the first cells of a sheet hold, by its name. */
async function column(ws: WsClient, name: string, c = 0): Promise<(string | null)[]> {
  const { index } = (await ws.call("sheets")).find((s) => s.name === name)!;
  const { rows } = await ws.call("sheet_fetch", { sheet: index, row_start: 0, row_count: 6, column_count: 6 });
  return Array.from({ length: 6 }, (_, r) => rows[r]?.[c]?.[0] ?? null);
}
/** Keep the first message with one of `ops` from the server until `go()`; `then` is done just before it. */
function gate(line: Line, ops: string[], then = async () => {}): () => void {
  let go = () => {}, shut = true;
  const opened = new Promise<void>((ok) => { go = ok; });
  line.before = async (op) => { if (shut && ops.includes(op)) { shut = false; await opened; await then(); } };
  return go;
}
/** Text pasted from another app, as an event of its own: Firefox gives a test no paste with the keys. */
const paste = (page: Page, text: string) => page.evaluate((text) => {
  const data = new DataTransfer(), event = new Event("paste", { bubbles: true, cancelable: true });
  data.setData("text/plain", text);
  Object.defineProperty(event, "clipboardData", { value: data });
  document.querySelector(".grid-host")!.dispatchEvent(event);
}, text);
const put = (ws: WsClient, sheet: number, row: number, column: number, value: string) => ws.call("sheet_set", { sheet, inputs: [{ row, column, value }] });
async function middle(page: Page, name: string): Promise<[number, number]> {
  const box = (await tab(page, name).boundingBox())!;
  return [box.x + box.width / 2, box.y + box.height / 2];
}

const DELAYS = [0, 300, 3000];

for (const ms of DELAYS) {
  for (const field of ["cell", "bar"]) for (const hold of [80, 500]) {
    test(`a key pressed ${hold} ms into the press on a tab is for that sheet (${field}, answers ${ms} ms late)`, async ({ page }) => {
      const { ws, line } = await start(page, "Calc", "Other");
      await goToCell(page, "B2");
      if (field === "bar") await bar(page).click();
      await page.keyboard.type("first");
      line.ms = ms;
      await page.mouse.move(...await middle(page, "Other"));
      await page.mouse.down();
      await page.keyboard.press("w");
      await page.waitForTimeout(hold);
      await page.keyboard.press("x");
      await page.mouse.up();
      await page.keyboard.type("yz");
      await expect(editor(page)).toHaveValue("wxyz");
      await expect(open(page)).toHaveText("Other");
      await page.keyboard.press("Enter");
      line.ms = 0;
      await expect.poll(() => column(ws, "Other")).toEqual(["wxyz", null, null, null, null, null]);
      expect(await column(ws, "Calc", 1)).toEqual([null, "first", null, null, null, null]);
      expect(await column(ws, "Calc")).toEqual([null, null, null, null, null, null]);
      await expect(errors(page)).toHaveCount(0);
    });
  }

  test(`keys that change text act on the sheet just opened as on any other (answers ${ms} ms late)`, async ({ page }) => {
    test.setTimeout(120_000);
    const mod = "ControlOrMeta", { ws, line } = await start(page, "Calc", "Same", "Other");
    await put(ws, 0, 0, 3, "CLIP");
    const press = async (...keys: string[]) => { for (const k of keys) await page.keyboard.press(k); };
    const ways: [string, () => Promise<void>][] = [
      ["Backspace", async () => { await page.keyboard.type("teh"); await press("Backspace", "Backspace"); await page.keyboard.type("he"); }],
      ["select all", async () => { await page.keyboard.type("abc"); await press(`${mod}+a`); await page.keyboard.type("z"); }],
      ["undo", async () => { await page.keyboard.type("abc"); await press(`${mod}+z`); await page.keyboard.type("d"); }],
      ["F2 and Home", async () => { await press("F2", "Home"); await page.keyboard.type("X"); }],
      ["paste", async () => { await page.keyboard.type("ab"); await press(`${mod}+v`); await page.keyboard.type("c"); }],
      ["an emoji", async () => { await page.keyboard.type("a"); await page.keyboard.insertText("😀"); await page.keyboard.type("b"); }],
      ["arrows in the text", async () => { await page.keyboard.type("="); await page.keyboard.type("1+3"); await press("ArrowLeft"); await page.keyboard.type("2"); }],
    ];
    // Something to paste, from the text of the bar.
    await goToCell(page, "D1");
    await expect(bar(page)).toHaveValue("CLIP");
    await bar(page).click();
    await press(`${mod}+a`, `${mod}+c`, "Escape");
    for (const [i, [way, type]] of ways.entries()) {
      const results: (string | null)[][] = [];
      for (const [name, index] of [["Same", 1], ["Other", 2]] as const) {
        await put(ws, index, 0, 0, "old");
        if (name === "Same") {
          await tab(page, "Same").click();
          await expect(open(page)).toHaveText("Same");
          await expect(bar(page)).toHaveValue("old");
          await type();
        } else {
          await tab(page, "Other").click();
          await expect(bar(page)).toHaveValue("old");
          await tab(page, "Calc").click();
          await expect(open(page)).toHaveText("Calc");
          await goToCell(page, "B2");
          await page.keyboard.type(`first ${i}`);
          line.ms = ms;
          await tab(page, "Other").click();
          // The text of the cell itself has to be there before it is changed.
          if (way === "F2 and Home") await expect(bar(page)).toHaveValue("old");
          await type();
        }
        const typed = await editor(page).inputValue();
        await press("Enter");
        line.ms = 0;
        await expect.poll(async () => (await column(ws, name))[0], way).not.toBe("old");
        results.push([typed, ...await column(ws, name)]);
        await press("ArrowUp");
        await expect(at(page)).toHaveText("A1");
      }
      expect(results[1], way).toEqual(results[0]);
      expect((await column(ws, "Calc", 1))[1], way).toBe(`first ${i}`);
    }
    await expect(errors(page)).toHaveCount(0);
  });

  test(`the find box takes what follows Mod+F on the sheet just opened (answers ${ms} ms late)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc", "Other");
    await goToCell(page, "B2");
    await page.keyboard.type("first");
    line.ms = ms;
    await tab(page, "Other").click();
    await page.keyboard.press("ControlOrMeta+f");
    await page.keyboard.type("a2");
    await expect(page.getByRole("searchbox", { name: "Find" })).toHaveValue("a2");
    line.ms = 0;
    await expect.poll(async () => (await column(ws, "Calc", 1))[1]).toBe("first");
    expect((await column(ws, "Other"))[0]).toBeNull();
  });

  for (const field of ["bar", "cell"]) test(`entries typed in the ${field} without a pause go one below the other (answers ${ms} ms late)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    if (field === "bar") await bar(page).click();
    line.ms = ms;
    for (const v of ["v1", "v2", "v3"]) { await page.keyboard.type(v); await page.keyboard.press("Enter"); }
    // Tab goes on to the side, and an entry in a cell that is still being saved starts from what it has.
    for (const v of ["w1", "w2"]) { await page.keyboard.type(v); await page.keyboard.press("Tab"); }
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.type("w3");
    await page.keyboard.press("Enter");
    line.ms = 0;
    await expect.poll(async () => [...(await column(ws, "Calc")).slice(0, 4), (await column(ws, "Calc", 1))[3]], { timeout: 30_000 }).toEqual(["v1", "v2", "v3", "w1", "w3"]);
    await expect(page.getByText("Saved", { exact: true }).first()).toBeVisible();
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });

  test(`an entry in each row of a table from the bar, without a pause (answers ${ms} ms late)`, async ({ page }) => {
    const { ws, line, wb } = await start(page, "Calc");
    await ws.call("create_table_from_query", { name: "orders", sql: "SELECT i::INTEGER AS id, 'x' AS name FROM range(1, 9) r(i) ORDER BY i" });
    await tab(page, "orders").click();
    await goToCell(page, "B2");
    await expect(bar(page)).toHaveValue("x");
    await bar(page).click();
    await page.keyboard.press("ControlOrMeta+a");
    line.ms = ms;
    for (const v of ["n1", "n2", "n3"]) { await page.keyboard.type(v); await page.keyboard.press("Enter"); }
    line.ms = 0;
    await expect.poll(() => server.exportCsv(wb, { table: "orders" }), { timeout: 30_000 }).toMatch(/1,n1\s+2,n2\s+3,n3\s+4,x/);
    await expect(errors(page)).toHaveCount(0);
  });

  test(`what is typed after Move sheet is for the sheet that stays open (answers ${ms} ms late)`, async ({ page }) => {
    test.setTimeout(90_000);
    const { ws, line } = await start(page, "Calc", "Other", "Third");
    await goToCell(page, "B2");
    await page.keyboard.type("aa");
    line.ms = ms;
    await menuCommand(page, "Sheet", "Move sheet right");
    await page.keyboard.type("bb");
    await page.keyboard.press("Enter");
    await page.keyboard.type("cc");
    await page.keyboard.press("Enter");
    await expect(page.locator(".tab-name")).toHaveText(["Other", "Calc", "Third"], { timeout: 15_000 });
    line.ms = 0;
    // Nothing is held: `bb` replaces `aa` in the cell that is still selected, as with no move.
    await expect.poll(() => column(ws, "Calc", 1), { timeout: 40_000 }).toEqual([null, "bb", "cc", null, null, null]);
    expect(await column(ws, "Other", 1)).toEqual([null, null, null, null, null, null]);
    await expect(open(page)).toHaveText("Calc");
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });

  test(`the sheet beside a hidden one is shown, and what is typed is for it (answers ${ms} ms late)`, async ({ page }) => {
    const { ws, line } = await start(page, "One", "Two", "Three");
    await tab(page, "Two").click();
    await goToCell(page, "A1");
    await page.keyboard.type("aa");
    line.ms = ms;
    await menuCommand(page, "Sheet", /^Hide sheet/);
    await page.keyboard.type("bb");
    await page.keyboard.press("Enter");
    await expect(open(page)).toHaveText("Three");
    await expect(page.locator(".tab-name")).toHaveText(["One", "Three"], { timeout: 20_000 });
    line.ms = 0;
    await expect.poll(async () => (await column(ws, "Three"))[0]).toBe("bb");
    // The last one gives way to the one before it.
    await menuCommand(page, "Sheet", /^Hide sheet/);
    await expect(open(page)).toHaveText("One");
    await page.keyboard.type("cc");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await column(ws, "One"))[0]).toBe("cc");
    await ws.call("sheet_unhide", { name: "Two" });
    expect((await column(ws, "Two"))[0]).toBe("aa");
    await expect(errors(page)).toHaveCount(0);
  });
}

test("the sheet beside one that another window hides is shown", async ({ page }) => {
  const { ws } = await start(page, "One", "Two", "Three");
  await tab(page, "Two").click();
  await expect(open(page)).toHaveText("Two");
  await ws.call("sheet_hide", { sheet: 1 });
  await expect(open(page)).toHaveText("Three");
  await expect(page.locator(".tab-name")).toHaveText(["One", "Three"]);
  await expect(errors(page)).toHaveCount(0);
});

for (const [way, go] of [
  ["New sheet", async (page: Page) => { await page.getByRole("button", { name: "New sheet", exact: true }).click(); await page.getByRole("menuitem", { name: /New sheet/ }).click(); }],
  ["Duplicate sheet", (page: Page) => menuCommand(page, "Sheet", "Duplicate sheet")],
  ["Turn sheet into a table", (page: Page) => menuCommand(page, "Sheet", "Turn sheet into a table")],
] as const) test(`keys pressed before the sheet of “${way}” is there are entered nowhere, and that is said`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Other");
  await put(ws, 0, 0, 0, "head");
  await put(ws, 0, 1, 0, "row");
  await expect(bar(page)).toHaveValue("head");
  await goToCell(page, "A3");
  await page.keyboard.type("first");
  line.ms = 500;
  await go(page);
  // With an Enter in it, it is more than the start of an entry.
  await page.keyboard.type("lo");
  await page.keyboard.insertText("😀");
  await page.keyboard.type("stx");
  await page.keyboard.press("Backspace");
  await expect(page.locator(".busy")).toHaveText("Adding the sheet…");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Delete");
  await expect(errors(page)).toContainText(/“lo😀st” was not entered: the .* (not there yet|being made)\./);
  line.ms = 0;
  await expect(page.locator(".busy")).toBeHidden();
  const cells = JSON.stringify(await Promise.all((await ws.call("sheets")).map((s) => column(ws, s.name))));
  expect(cells).not.toContain("lo");
  if (way !== "Turn sheet into a table") expect(await column(ws, "Calc")).toEqual(["head", "row", "first", null, null, null]);
  // From now on the keys are for the new sheet.
  await expect(open(page)).not.toHaveText("Other");
  await goToCell(page, "F1");
  await page.keyboard.type("on");
  await page.keyboard.press("Enter");
  const name = (await open(page).textContent())!;
  await expect.poll(async () => (await column(ws, name, 5))[0]).toBe("on");
});

test("a sheet that is on its way is not waited for once another tab is pressed", async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Other");
  line.ms = 500;
  await menuCommand(page, "Sheet", "Duplicate sheet");
  await page.keyboard.type("lost");
  await expect(page.locator(".busy")).toBeVisible();
  await tab(page, "Other").click();
  await page.keyboard.type("here");
  await page.keyboard.press("Enter");
  await expect(errors(page)).toContainText("“lost” was not entered");
  await expect(page.locator(".tab-name")).toHaveCount(3);
  await expect(open(page)).toHaveText("Other");
  line.ms = 0;
  await expect.poll(async () => (await column(ws, "Other"))[0]).toBe("here");
});

test("a press on something else does not let the next key replace the entry", async ({ page }) => {
  const { ws } = await start(page, "Calc", "Other");
  await goToCell(page, "B2");
  await page.keyboard.type("first");
  await page.getByRole("button", { name: "All sheets" }).hover();
  await page.mouse.down();
  await page.keyboard.press("w");
  await page.mouse.up();
  await expect(page.getByRole("dialog", { name: "All sheets" })).toBeVisible();
  await expect(editor(page)).toBeHidden();
  await expect.poll(() => column(ws, "Calc", 1)).toEqual([null, "first", null, null, null, null]);
});

test("a tab is dragged to its new place while something is typed, and a double click still renames", async ({ page }) => {
  const { ws } = await start(page, "One", "Two", "Three");
  await goToCell(page, "B2");
  await page.keyboard.type("first");
  await tab(page, "Three").dragTo(tab(page, "One"));
  await expect(page.locator(".tab-name")).toHaveText(["Three", "One", "Two"]);
  // As a press opens it, a drag does.
  await expect(open(page)).toHaveText("Three");
  await page.keyboard.type("next");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await column(ws, "Three"))[0]).toBe("next");
  expect((await column(ws, "One", 1))[1]).toBe("first");
  await tab(page, "Two").dblclick();
  await expect(page.getByRole("dialog", { name: "Rename sheet" })).toBeVisible();
  await page.keyboard.type("Renamed");
  await page.keyboard.press("Enter");
  await expect(tab(page, "Renamed")).toHaveAttribute("aria-selected", "true");
});

test("an entry for a sheet that another window deleted is said with that sheet's name", async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Other", "Third");
  line.ms = 1500;
  await ws.call("sheet_delete", { sheet: 1, layout: (await ws.call("sheets"))[1].layout });
  await tab(page, "Other").click();
  await page.keyboard.type("lostword");
  await expect(errors(page)).toContainText("“lostword” was not entered: the sheet Other is gone.", { timeout: 15_000 });
  await expect(open(page)).toHaveText("Third");
  line.ms = 0;
  expect(await column(ws, "Third")).toEqual([null, null, null, null, null, null]);

  // Saved before the page heard of it: refused, and said with its place.
  line.ms = 1500;
  await ws.call("sheet_delete", { sheet: 1, layout: (await ws.call("sheets"))[1].layout });
  await page.keyboard.type("word");
  await page.keyboard.press("Enter");
  await expect(note(page)).toContainText("Third!A1, “word”", { timeout: 15_000 });
  line.ms = 0;
  expect(await column(ws, "Calc")).toEqual([null, null, null, null, null, null]);
});

test("a formula that ends at an open bracket is not saved with Enter or Tab either", async ({ page }) => {
  const { ws } = await start(page, "Calc");
  for (const field of ["cell", "bar"]) for (const key of ["Enter", "Tab", "Shift+Enter"]) {
    await goToCell(page, "B2");
    if (field === "bar") await bar(page).click();
    await page.keyboard.type("=SUM(");
    await page.keyboard.press(key);
    await expect(problem(page)).toHaveText(UNFINISHED);
    await expect(at(page)).toHaveText("B2");
    const input = field === "bar" ? bar(page) : editor(page);
    await expect(input).toBeFocused();
    await expect(input).toHaveValue("=SUM(");
    // The rest is typed where it broke off.
    await page.keyboard.type("1,2)");
    await expect(input).toHaveValue("=SUM(1,2)");
    await page.keyboard.press("Escape");
    await expect(problem(page)).toBeHidden();
    await page.keyboard.press("Escape");
    await expect(editor(page)).toBeHidden();
  }
  expect(await column(ws, "Calc", 1)).toEqual([null, null, null, null, null, null]);
});

test("one Escape gives up a formula while another sheet is shown for it", async ({ page }) => {
  const { ws } = await start(page, "Calc", "Other");
  await goToCell(page, "B2");
  await page.keyboard.type("=SUM(");
  await tab(page, "Other").click();
  await expect(open(page)).toHaveText("Other");
  await expect(bar(page)).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(open(page)).toHaveText("Calc");
  await expect(at(page)).toHaveText("B2");
  await expect(bar(page)).toHaveValue("");
  expect((await column(ws, "Calc", 1))[1]).toBeNull();
});

test("a reload asks while something is typed or was refused, and not otherwise", async ({ page }) => {
  const { ws, wb } = await start(page, "Calc");
  await ws.call("create_table_from_query", { name: "orders", sql: "SELECT i::INTEGER AS id FROM range(1, 9) r(i) ORDER BY i" });
  const asked: string[] = [];
  let stay = true;
  page.on("dialog", (d) => { asked.push(d.type()); void (stay ? d.dismiss() : d.accept()); });
  const reload = () => page.evaluate(() => { location.reload(); });
  await tab(page, "orders").click();
  await goToCell(page, "A3");
  await page.keyboard.type("abc");
  await reload();
  await expect.poll(() => asked).toEqual(["beforeunload"]);
  await expect(editor(page)).toHaveValue("abc");
  await tab(page, "Calc").click();
  await expect(note(page)).toContainText("orders!A3, “abc”");
  await reload();
  await expect.poll(() => asked).toEqual(["beforeunload", "beforeunload"]);
  await note(page).getByRole("button", { name: "Discard" }).click();
  // An editor in which nothing was changed holds nothing.
  await page.keyboard.press("F2");
  await expect(editor(page)).toBeFocused();
  stay = false;
  await page.goto(`${server.url}/w/${wb}?again`);
  await expect(note(page)).toBeHidden();
  await expect(at(page)).toHaveText("A1");
  expect(asked).toHaveLength(2);
});

const reorder = (ws: WsClient, sheet: number, to: number) => ws.call("sheet_reorder", { sheet, to });
const names = (page: Page) => page.locator(".tab-name");
const messages = (page: Page) => page.locator(".toast");

for (const ms of DELAYS) {
  test(`an entry that is still being saved is shown, and edited, when its sheet is opened again (${ms} ms to the server)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc", "Other");
    await goToCell(page, "B2");
    line.out = ms;
    await page.keyboard.type("one");
    await tab(page, "Other").click();
    await expect(open(page)).toHaveText("Other");
    await tab(page, "Calc").click();
    await expect(open(page)).toHaveText("Calc");
    // Not waited for: the bar has the text now, or an edit that begins now is without it.
    await page.keyboard.press("F2");
    await expect(editor(page)).toHaveValue("one");
    await page.keyboard.press("End");
    await page.keyboard.type("+x");
    await page.keyboard.press("Enter");
    // And once more, over that one, with the formula bar.
    await tab(page, "Other").click();
    await tab(page, "Calc").click();
    await goToCell(page, "B2");
    await bar(page).click();
    await page.keyboard.press("End");
    await page.keyboard.type("y");
    await page.keyboard.press("Enter");
    line.out = 0;
    await expect.poll(async () => (await column(ws, "Calc", 1))[1], { timeout: 40_000 }).toBe("one+xy");
    await expect(page.getByText("Saved", { exact: true }).first()).toBeVisible({ timeout: 40_000 });
    await expect(bar(page)).toHaveValue("");
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });

  test(`a formula and a table's cell that are still being saved are shown too (${ms} ms to the server)`, async ({ page }) => {
    const { ws, line, wb } = await start(page, "Calc", "Other");
    await ws.call("create_table_from_query", { name: "orders", sql: "SELECT i::INTEGER AS id, 'x' AS name FROM range(1, 9) r(i) ORDER BY i" });
    await expect(tab(page, "orders")).toBeVisible();
    line.out = ms;
    await page.keyboard.type("=1+2");
    await tab(page, "orders").click();
    await tab(page, "Calc").click();
    await expect(bar(page)).toHaveValue("=1+2");
    line.out = 0;
    await tab(page, "orders").click();
    await goToCell(page, "B2");
    await expect(bar(page)).toHaveValue("x");
    line.out = ms;
    await page.keyboard.type("new");
    await tab(page, "Calc").click();
    await tab(page, "orders").click();
    await expect(bar(page)).toHaveValue("new");
    await page.keyboard.press("F2");
    await page.keyboard.type("er");
    await page.keyboard.press("Enter");
    line.out = 0;
    await expect.poll(() => server.exportCsv(wb, { table: "orders" }), { timeout: 40_000 }).toMatch(/1,newer\s+2,x/);
    expect((await column(ws, "Calc"))[0]).toBe("3");
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });

  for (const way of ["F2", "a double click", "a click in the bar"]) test(`${way} straight after a sheet is opened starts from what the cell holds (answers ${ms} ms late)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc", "Other");
    await put(ws, 1, 0, 0, "2500");
    await tab(page, "Other").click();
    await expect(bar(page)).toHaveValue("2500");
    await page.keyboard.press("F2");
    const cell = (await editor(page).boundingBox())!;
    await page.keyboard.press("Escape");
    await tab(page, "Calc").click();
    await expect(open(page)).toHaveText("Calc");
    line.ms = ms;
    await tab(page, "Other").click();
    if (way === "F2") await page.keyboard.press("F2");
    else if (way === "a double click") await page.mouse.dblclick(cell.x + 20, cell.y + 10);
    else await bar(page).click();
    await page.keyboard.press("End");
    await page.keyboard.type("1");
    const field = way === "a click in the bar" ? bar(page) : editor(page);
    await expect(field).toBeFocused({ timeout: 20_000 });
    await expect(field).toHaveValue("25001");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await column(ws, "Other"))[0], { timeout: 20_000 }).toBe("25001");
    // The same with no pause before Enter, which goes on to the cell below.
    line.ms = 0;
    await tab(page, "Calc").click();
    await expect(open(page)).toHaveText("Calc");
    line.ms = ms;
    await tab(page, "Other").click();
    await page.keyboard.press("ControlOrMeta+Home");
    if (way === "F2") await page.keyboard.press("F2");
    else if (way === "a double click") await page.mouse.dblclick(cell.x + 20, cell.y + 10);
    else await bar(page).click();
    await page.keyboard.press("End");
    await page.keyboard.type("2");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await column(ws, "Other"))[0], { timeout: 30_000 }).toBe("250012");
    line.ms = 0;
    await expect(at(page)).toHaveText("A2");
    await expect(errors(page)).toHaveCount(0);
  });

  test(`letters typed right after New sheet or Duplicate sheet are all in the new sheet (answers ${ms} ms late)`, async ({ page }) => {
    test.setTimeout(90_000);
    const { ws, line } = await start(page, "Calc");
    for (const [i, go] of [
      () => menuCommand(page, "Insert", /^New sheet/),
      () => menuCommand(page, "Sheet", "Duplicate sheet"),
    ].entries()) {
      line.ms = ms;
      await go();
      await page.keyboard.type("apple pie", { delay: 40 });
      await expect(names(page)).toHaveCount(i + 2, { timeout: 30_000 });
      // It keeps its last text while it is hidden.
      await expect(editor(page)).toBeFocused({ timeout: 30_000 });
      await expect(editor(page)).toHaveValue("apple pie");
      await page.keyboard.press("Enter");
      line.ms = 0;
      const name = (await open(page).textContent())!;
      expect(name).not.toBe("Calc");
      await expect.poll(async () => (await column(ws, name))[0], { timeout: 30_000 }).toBe("apple pie");
      expect((await column(ws, "Calc"))[0]).toBeNull();
      await tab(page, "Calc").click();
      await expect(open(page)).toHaveText("Calc");
    }
    await expect(errors(page)).toHaveCount(0);
  });

  test(`the open sheet is deleted in another window: that is said with its name, and where one is now (answers ${ms} ms late)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc", "Other", "Third");
    await tab(page, "Other").click();
    await expect(open(page)).toHaveText("Other");
    line.ms = ms;
    await ws.call("sheet_delete", { sheet: 1, layout: (await ws.call("sheets"))[1].layout });
    await expect(open(page)).toHaveText("Third", { timeout: 20_000 });
    await expect(messages(page).filter({ hasText: "The sheet Other is gone: it was deleted or hidden elsewhere. This is Third." })).toBeVisible();
    // Who does not look up from the keys: nothing of that goes to the other sheet.
    await page.keyboard.type("word", { delay: 30 });
    await expect(errors(page)).toContainText("“word” was not entered: the sheet Other is gone.");
    line.ms = 0;
    await expect(page.locator(".grid-host[role=grid], [role=grid]").first()).toBeFocused();
    await page.keyboard.type("next");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await column(ws, "Third"))[0]).toBe("next");
  });

  test(`another window moves the sheet between two others while its entries are being saved (${ms} ms to the server)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc", "Two", "Three", "Four");
    line.out = ms;
    // The first entry gets there when the sheet has moved already, which the page cannot know.
    let moved = false;
    line.before = async (op) => { if (op === "sheet_set" && !moved) { moved = true; await reorder(ws, 0, 2); } };
    for (const v of ["e1", "e2", "e3"]) { await page.keyboard.type(v); await page.keyboard.press("Enter"); }
    line.out = 0;
    await expect(names(page)).toHaveText(["Two", "Three", "Calc", "Four"], { timeout: 20_000 });
    await expect.poll(async () => (await column(ws, "Calc")).slice(0, 4), { timeout: 30_000 }).toEqual(["e1", "e2", "e3", null]);
    for (const other of ["Two", "Three", "Four"]) expect(await column(ws, other), other).toEqual([null, null, null, null, null, null]);
    await expect(note(page)).toBeHidden();
    await expect(errors(page)).toHaveCount(0);
  });

  test(`another window adds a row while entries are being saved: each one is kept, with its place (${ms} ms to the server)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc", "Two");
    line.out = ms;
    let added = false;
    line.before = async (op) => {
      if (op !== "sheet_set" || added) return;
      added = true;
      await ws.call("sheet_insert_rows", { sheet: 0, at: 0, count: 1, layout: (await ws.call("sheets"))[0].layout });
    };
    for (const v of ["e1", "e2"]) { await page.keyboard.type(v); await page.keyboard.press("Enter"); }
    line.out = 0;
    for (const [cell, text] of [["A1", "e1"], ["A2", "e2"]]) {
      await expect(note(page)).toContainText(`Calc!${cell}, “${text}”`, { timeout: 30_000 });
      await expect(note(page)).toContainText("rows, columns or cells of the sheet were added, deleted or moved");
      await note(page).getByRole("button", { name: "Discard" }).click();
    }
    await expect(note(page)).toBeHidden();
    expect(await column(ws, "Calc")).toEqual([null, null, null, null, null, null]);
  });
}

for (const [hold, what] of [["sheet_fetch", "cells"], ["sheets", "list of sheets"]]) test(`entries typed after another window moved the sheet, before the new ${what} came, are saved in it`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Two", "Three", "Four");
  line.hold = hold;
  await reorder(ws, 0, 2);
  if (hold === "sheet_fetch") await expect(names(page)).toHaveText(["Two", "Three", "Calc", "Four"]);
  for (const v of ["e1", "e2", "e3"]) { await page.keyboard.type(v); await page.keyboard.press("Enter"); }
  // Long enough for an entry that would be refused at once.
  await page.waitForTimeout(500);
  line.release();
  await expect(names(page)).toHaveText(["Two", "Three", "Calc", "Four"]);
  await expect.poll(async () => (await column(ws, "Calc")).slice(0, 4)).toEqual(["e1", "e2", "e3", null]);
  for (const other of ["Two", "Three", "Four"]) expect(await column(ws, other), other).toEqual([null, null, null, null, null, null]);
  await expect(note(page)).toBeHidden();
  await expect(errors(page)).toHaveCount(0);
});

test("an entry is sent once more after its sheet was moved, and then kept in a note", async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Two", "Three");
  let sent = 0;
  line.before = async (op) => {
    if (op !== "sheet_set") return;
    sent++;
    await reorder(ws, (await ws.call("sheets")).findIndex((s) => s.name === "Calc"), sent);
  };
  await page.keyboard.type("alone");
  await page.keyboard.press("Enter");
  await expect(note(page)).toContainText("Calc!A1, “alone”", { timeout: 20_000 });
  expect(sent).toBe(2);
  // The note is one key away from the cells, and says so.
  await expect(note(page)).toContainText("F6");
  line.before = undefined;
  await page.locator(".grid-host[role=grid], [role=grid]").first().focus();
  await page.keyboard.press("F6");
  await expect(note(page).getByRole("button", { name: "Correct" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(editor(page)).toHaveValue("alone");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await column(ws, "Calc"))[0]).toBe("alone");
  for (const other of ["Two", "Three"]) expect((await column(ws, other))[0]).toBeNull();
});

test("a press on a tab whose pointerup never comes gives the keyboard to the cells", async ({ page }) => {
  const { ws } = await start(page, "Calc", "Other", "Third");
  const press = (name: string, types: string[]) => tab(page, name).evaluate((el, types) => {
    for (const type of types) {
      const up = document.querySelector(`[data-sheet="${(el as HTMLElement).dataset.sheet}"]`)!;
      const init = { bubbles: true, cancelable: true, button: 0, detail: 1, clientX: 1, clientY: 1 };
      if (type === "pointerdown") up.dispatchEvent(new PointerEvent(type, { ...init, isPrimary: true, pointerType: "mouse" }));
      else if (up.dispatchEvent(new MouseEvent(type, init)) && type === "mousedown") (up as HTMLElement).focus();
    }
  }, types);
  for (const [i, end] of [["mouseup", "click"], ["mouseup"], ["click"], []].entries()) {
    await tab(page, "Calc").click();
    await goToCell(page, `B${i + 1}`);
    await page.keyboard.type(`first ${i}`);
    await press("Other", ["pointerdown", "mousedown", ...end]);
    await expect(open(page)).toHaveText("Other");
    await goToCellByKeys(page, i);
    await page.keyboard.type("word");
    await expect(editor(page)).toHaveValue("word");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await column(ws, "Other"))[i], String(end)).toBe("word");
    expect((await column(ws, "Calc", 1))[i]).toBe(`first ${i}`);
    // The row of tabs is let go for the next round.
    await page.evaluate(() => window.dispatchEvent(new PointerEvent("pointerup")));
  }
  // Who goes to the tabs with the keyboard keeps their keys.
  await tab(page, "Other").focus();
  await page.keyboard.press("ArrowRight");
  await expect(open(page)).toHaveText("Third");
  await expect(tab(page, "Third")).toBeFocused();
});
/** Down from the first cell, with the first key pressed right after the tab. */
async function goToCellByKeys(page: Page, rows: number): Promise<void> {
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < rows; i++) await page.keyboard.press("ArrowDown");
  await expect(at(page)).toHaveText(`A${rows + 1}`);
}

test("a press on another cell ends the wait for a cell's text", async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Other");
  await put(ws, 1, 0, 0, "2500");
  await tab(page, "Other").click();
  await goToCell(page, "B3");
  await page.keyboard.press("F2");
  const other = (await editor(page).boundingBox())!;
  await page.keyboard.press("Escape");
  await goToCell(page, "A1");
  await tab(page, "Calc").click();
  await expect(open(page)).toHaveText("Calc");
  line.ms = 1500;
  await tab(page, "Other").click();
  await page.keyboard.press("F2");
  await page.keyboard.type("9");
  await page.mouse.click(other.x + 20, other.y + 10);
  await expect(at(page)).toHaveText("B3");
  await expect(errors(page)).toContainText("“9” was not entered: the cell was still being loaded.");
  await page.keyboard.type("here");
  await page.keyboard.press("Enter");
  line.ms = 0;
  await expect.poll(async () => (await column(ws, "Other", 1))[2]).toBe("here");
  expect((await column(ws, "Other"))[0]).toBe("2500");
});

test("F2 puts the caret at the end of the text and selects nothing", async ({ page }) => {
  const { ws } = await start(page, "Calc");
  await put(ws, 0, 0, 0, "abc");
  await expect(bar(page)).toHaveValue("abc");
  await page.keyboard.press("F2");
  expect(await editor(page).evaluate((e: HTMLTextAreaElement) => [e.selectionStart, e.selectionEnd])).toEqual([3, 3]);
  await page.keyboard.type("d");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await column(ws, "Calc"))[0]).toBe("abcd");
});

test("typing over cells that were just pasted blames nobody", async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  await put(ws, 0, 0, 2, "old");
  await goToCell(page, "C1");
  await expect(bar(page)).toHaveValue("old");
  line.out = 400;
  // An event of its own: Firefox gives a test no paste with the keys.
  await page.evaluate(() => {
    const data = new DataTransfer(), event = new Event("paste", { bubbles: true, cancelable: true });
    data.setData("text/plain", "p1\np2\n");
    data.setData("text/html", "<table><tr><td>p1</td></tr><tr><td>p2</td></tr></table>");
    Object.defineProperty(event, "clipboardData", { value: data });
    document.querySelector(".grid-host")!.dispatchEvent(event);
  });
  await page.keyboard.type("mine");
  await page.keyboard.press("Enter");
  line.out = 0;
  await expect.poll(async () => (await column(ws, "Calc", 2)).slice(0, 3), { timeout: 20_000 }).toEqual(["mine", "p2", null]);
  await expect(page.getByText("Saved", { exact: true }).first()).toBeVisible();
  await expect(page.getByText(/[Ss]omeone else/)).toHaveCount(0);
  await expect(errors(page)).toHaveCount(0);
});

for (const ms of [0, 300]) for (const kind of ["plain cells", "cells with a rule"]) test(`quick undos after quick entries take back all of them (${kind}, ${ms} ms to the server)`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  if (kind === "cells with a rule") {
    await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [], validations: [{ area: { row: 0, column: 0, rows: 5, columns: 1 }, kind: "whole", min: 1, max: 5, warn: true, alert: "information", title: "Out of range", message: "Usually 1 to 5" }] } });
    await page.reload();
    await goToCell(page, "A5");
    // The page has read the rule once it says something.
    await page.keyboard.type("9");
    await page.keyboard.press("Enter");
    await expect(messages(page)).toContainText("Usually 1 to 5");
    await expect.poll(async () => (await column(ws, "Calc"))[4]).toBe("9");
    await goToCell(page, "A1");
  }
  line.out = ms;
  line.done = {};
  for (const v of ["1", "2", "3", "4"]) { await page.keyboard.type(v); await page.keyboard.press("Enter"); }
  for (let i = 0; i < 4; i++) await page.keyboard.press("ControlOrMeta+z");
  line.out = 0;
  // The sheet ends as it began: only the answers say that all of them are done.
  await expect.poll(() => [line.done.sheet_set, line.done.step_undo], { timeout: 20_000 }).toEqual([4, 4]);
  await expect(page.getByText("Saved", { exact: true }).first()).toBeVisible();
  const left = [null, null, null, null, kind === "cells with a rule" ? "9" : null, null];
  await expect.poll(() => column(ws, "Calc"), { timeout: 20_000 }).toEqual(left);
  // And nothing comes after them.
  await page.waitForTimeout(1000);
  expect(await column(ws, "Calc")).toEqual(left);
  await expect(errors(page)).toHaveCount(0);
});

/** A workbook with the sheet Calc and the table trips, the table open with its first city selected. */
async function trips(page: Page) {
  const all = await start(page, "Calc"), { ws } = all;
  await ws.call("create_table_from_query", { name: "trips", sql: "SELECT * FROM (VALUES (1, 'old'), (2, 'x')) v(id, city)" });
  await tab(page, "trips").click();
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("old");
  const view = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
  return { ...all, cities: async () => (await ws.call("fetch", { view_id: view.view_id, row_start: 0, row_count: 10, column_start: 1, column_count: 1 })).rows.map((x) => x[0]),
    set: (value: string) => ws.call("edit", { view_id: view.view_id, edits: [{ row: 0, column: "city", value }] }) };
}

for (const ms of [0, 300]) {
  for (const on of ["a table", "an ordinary sheet"]) for (const way of ["typed over", "F2"]) test(`entries made over one that is refused are kept, not sent (${on}, ${way}, ${ms} ms)`, async ({ page }) => {
    let line: Line, theirs: () => Promise<unknown>, now: () => Promise<unknown>;
    if (on === "a table") {
      const t = await trips(page);
      line = t.line; theirs = () => t.set("theirs"); now = async () => (await t.cities())[0];
    } else {
      const s = await start(page, "Calc");
      await put(s.ws, 0, 1, 1, "old");
      await goToCell(page, "B2");
      await expect(bar(page)).toHaveValue("old");
      line = s.line; theirs = () => put(s.ws, 0, 1, 1, "theirs"); now = async () => (await column(s.ws, "Calc", 1))[1];
    }
    const go = gate(line, ["edit", "sheet_set"], async () => { await theirs(); });
    line.out = ms;
    await page.keyboard.type("mine");
    await page.keyboard.press("Enter");
    await page.keyboard.press("ArrowUp");
    if (way === "F2") await page.keyboard.press("F2");
    await page.keyboard.type("two");
    await page.keyboard.press("Enter");
    go();
    const text = way === "F2" ? "minetwo" : "two";
    await expect(note(page)).toContainText(`B2, “${text}”`);
    await expect(note(page)).toContainText("the entry made in this cell just before was refused");
    await page.waitForTimeout(ms + 300);
    expect(await now()).toBe("theirs");
    // It can still be entered, by the person.
    line.out = 0;
    // The message about the first one does not lie over the note.
    await expect(errors(page)).toContainText("someone else changed");
    await note(page).getByRole("button", { name: "Correct" }).click({ timeout: 3000 });
    await expect(editor(page)).toHaveValue(text);
    await page.keyboard.press("Enter");
    await expect.poll(now).toBe(text);
  });

  for (const first of ["$5", "1/2/2026", "3 apples", "50%", "TRUE", "é 12"]) for (const when of ["before", "after"]) {
    test(`an entry over ${first} is checked against what was saved: theirs came ${when} it was read (${ms} ms)`, async ({ page }) => {
      const { ws, line } = await start(page, "Calc");
      let sets = 0, came = false;
      line.before = async (op, m) => {
        if (op === "sheet_set") sets++;
        if (came || !(sets === 2 || (when === "before" && sets === 1 && op === "sheet_fetch" && m.row_count === 1))) return;
        came = true;
        await put(ws, 0, 0, 0, "theirs");
      };
      line.out = ms;
      await page.keyboard.type(first);
      await page.keyboard.press("Enter");
      await page.keyboard.press("ArrowUp");
      await page.keyboard.type("two");
      await page.keyboard.press("Enter");
      if (when === "before") await expect(note(page)).toContainText("Calc!A1, “two”");
      else await expect(errors(page)).toContainText("someone else changed A1");
      await page.waitForTimeout(ms + 300);
      expect((await column(ws, "Calc"))[0]).toBe("theirs");
    });
  }

  test(`entries over ones that are stored in another way are saved when nobody else is there (${ms} ms)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc", "Other");
    line.out = ms;
    let others = 0;
    // Somebody else works in other cells.
    line.before = async (op) => { if (op === "sheet_set") await put(ws, 1, 5, 5, String(others++)); };
    for (const first of ["$5", "1/2/2026", "3 apples", "50%", "TRUE", "=1+1"]) {
      await page.keyboard.type(first);
      await page.keyboard.press("Enter");
      await page.keyboard.press("ArrowUp");
      await page.keyboard.type(`over ${first}`);
      await page.keyboard.press("Enter");
    }
    await expect.poll(() => column(ws, "Calc"), { timeout: 40_000 }).toEqual(["over $5", "over 1/2/2026", "over 3 apples", "over 50%", "over TRUE", "over =1+1"]);
    await expect(note(page)).toBeHidden();
    await expect(errors(page)).toHaveCount(0);
  });

  const change = async (page: Page, way: string, text = "+x") => {
    if (way === "F2") await page.keyboard.press("F2");
    else if (way === "a double click") { const b = (await page.locator(".grid-host").boundingBox())!; await page.mouse.dblclick(b.x + 60, b.y + 36); }
    else await bar(page).click();
    await page.keyboard.type(text);
    await page.keyboard.press("Enter");
  };
  for (const way of ["F2", "a double click", "a click in the bar"]) test(`${way} right after a paste starts from what was pasted (${ms} ms)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    await put(ws, 0, 0, 0, "old");
    await expect(bar(page)).toHaveValue("old");
    const go = gate(line, ["sheet_paste_cells"]);
    line.out = ms;
    await paste(page, "p1");
    await change(page, way);
    go();
    await expect.poll(async () => (await column(ws, "Calc"))[0], { timeout: 20_000 }).toBe("p1+x");
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });

  for (const back of ["Undo", "Redo"]) test(`F2 right after ${back} starts from what that brought back (${ms} ms)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    for (const v of ["one", "two"]) { await page.keyboard.type(v); await page.keyboard.press("Enter"); await page.keyboard.press("ArrowUp"); }
    await expect.poll(async () => (await column(ws, "Calc"))[0]).toBe("two");
    if (back === "Redo") { await page.keyboard.press("ControlOrMeta+z"); await expect(bar(page)).toHaveValue("one"); await expect.poll(async () => (await column(ws, "Calc"))[0]).toBe("one"); }
    const go = gate(line, ["step_undo", "step_redo"]);
    line.out = ms;
    await page.keyboard.press(back === "Undo" ? "ControlOrMeta+z" : "ControlOrMeta+Shift+z");
    await change(page, "F2");
    go();
    await expect.poll(async () => (await column(ws, "Calc"))[0], { timeout: 20_000 }).toBe(back === "Undo" ? "one+x" : "two+x");
    await expect(errors(page)).toHaveCount(0);
  });

  test(`F2 right after two entries and an Undo, all still being saved, blames nobody (${ms} ms)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    const go = gate(line, ["sheet_set"]);
    line.out = ms;
    for (const v of ["one", "two"]) { await page.keyboard.type(v); await page.keyboard.press("Enter"); await page.keyboard.press("ArrowUp"); }
    await page.keyboard.press("ControlOrMeta+z");
    await change(page, "F2");
    go();
    await expect.poll(async () => (await column(ws, "Calc"))[0], { timeout: 30_000 }).toBe("one+x");
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });

  test(`F2 right after a fill or a clear starts from what that left (${ms} ms)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    await put(ws, 0, 0, 0, "src");
    await put(ws, 0, 1, 0, "old");
    await expect(bar(page)).toHaveValue("src");
    const go = gate(line, ["sheet_fill"]);
    line.out = ms;
    await page.keyboard.press("Shift+ArrowDown");
    await page.keyboard.press("ControlOrMeta+d");
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("ArrowDown");
    await expect(at(page)).toHaveText("A2");
    await change(page, "F2");
    go();
    await expect.poll(async () => (await column(ws, "Calc"))[1], { timeout: 20_000 }).toBe("src+x");
    line.out = 0;
    await goToCell(page, "A1");
    const clear = gate(line, ["sheet_set"]);
    line.out = ms;
    await page.keyboard.press("Delete");
    await change(page, "F2", "new");
    clear();
    await expect.poll(async () => (await column(ws, "Calc"))[0], { timeout: 20_000 }).toBe("new");
    await expect(errors(page)).toHaveCount(0);
  });
}

test("F6 goes through the note of a refused entry and on, both ways", async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  let added = false;
  line.before = async (op) => {
    if (op !== "sheet_set" || added) return;
    added = true;
    await ws.call("sheet_insert_rows", { sheet: 0, at: 0, count: 1, layout: (await ws.call("sheets"))[0].layout });
  };
  await page.keyboard.type("kept");
  await page.keyboard.press("Enter");
  await expect(note(page)).toBeVisible();
  const where = () => page.evaluate(() => { const a = document.activeElement!; return a.closest(".entry-refused") ? "note" : a.closest(".tabs") ? "tabs" : a.closest(".grid-host") ? "cells" : a.closest(".formula-bar") ? "bar" : a.className; });
  await page.locator(".grid-host[role=grid], [role=grid]").first().focus();
  expect(await where()).toBe("cells");
  await page.keyboard.press("F6");
  expect(await where()).toBe("note");
  await page.keyboard.press("F6");
  expect(await where()).toBe("tabs");
  await page.keyboard.press("Shift+F6");
  expect(await where()).toBe("note");
  await page.keyboard.press("Shift+F6");
  expect(await where()).toBe("cells");
  await page.keyboard.press("Shift+F6");
  expect(await where()).toBe("bar");
});

for (const what of ["refused", "full of changes"]) test(`an entry that cannot be checked is kept, not sent: the history is ${what}`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  let sets = 0;
  line.before = async (op, m) => {
    if (op === "sheet_set") sets++;
    if (op !== "history" || m.after === undefined) return;
    if (what === "refused") Object.assign(m, { op: "sheet_fetch", sheet: 99, row_start: 0, row_count: 1 });
    else await put(ws, 0, 0, 0, "theirs");
  };
  await page.keyboard.type("$5");
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowUp");
  await page.keyboard.type("two");
  await page.keyboard.press("Enter");
  await expect(note(page)).toContainText("Calc!A1, “two”");
  await page.waitForTimeout(300);
  expect(sets).toBe(1);
  expect((await column(ws, "Calc"))[0]).not.toBe("two");
});

test("an entry over a paste that was refused is kept, not sent", async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Other");
  await put(ws, 0, 0, 0, "old");
  await expect(bar(page)).toHaveValue("old");
  const go = gate(line, ["sheet_paste_cells"], async () => { await put(ws, 0, 0, 0, "theirs"); });
  const before = line.before!;
  line.before = async (op, m) => { await before(op, m); if (op === "sheet_paste_cells") m.sheet = 99; };
  await paste(page, "p1");
  await page.waitForTimeout(100);
  await page.keyboard.type("two");
  await page.keyboard.press("Enter");
  await tab(page, "Other").click();
  go();
  await expect(note(page)).toContainText("Calc!A1, “two”");
  await page.waitForTimeout(300);
  expect((await column(ws, "Calc"))[0]).toBe("theirs");
});
