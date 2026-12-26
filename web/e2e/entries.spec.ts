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

/** A page on a workbook with the sheets `names`. Once `line.ms` is set, answers of the server come that much later. */
async function start(page: Page, ...names: string[]) {
  const wb = await server.createWorkbook("Entries"), ws = await server.connect(wb), line = { ms: 0 };
  connected.push(ws);
  for (const name of names) await ws.call("sheet_create", { name });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    let last = Promise.resolve();
    client.onMessage((m) => srv.send(m));
    srv.onMessage((m) => {
      const wait = line.ms ? new Promise((r) => setTimeout(r, line.ms)) : null;
      last = last.then(async () => { await wait; client.send(m); });
    });
  });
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
