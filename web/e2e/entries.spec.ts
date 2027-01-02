// The end of an entry: what was typed is taken with its cell at the key or the press that ends it, the
// keyboard goes on at once, and the save follows. So nothing that is typed next can join it, replace
// it or go to the wrong sheet, however slow the server answers.

import { expect, test, type Page } from "@playwright/test";
import { Server, goToCell, menuCommand, menuItem, type WsClient } from "./server";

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
/** The selected cell. Its label says what the page has read there, also while something is typed over it. */
const selected = (page: Page) => page.locator("[role=gridcell][aria-selected=true]");
const UNFINISHED = /^Formula not saved: it ends at an open bracket\./;

/** A page on a workbook with the sheets `names`. Once `line.ms` is set, answers of the server come that
 *  much later; `line.out`: what the page sends gets there that much later. `line.before` is done before
 *  the server gets a message with that `op`. The answers to `line.hold` wait until `line.release()`.
 *  `line.done`: how many messages with an `op` were answered. */
type Line = { ms: number; out: number; before?: (op: string, m: Record<string, unknown>) => Promise<void>; hold?: string | string[]; release: () => void; done: Record<string, number> };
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
      if (op && [line.hold].flat().includes(op)) { held.push(m); return; }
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
/** `n` changes with that `op` were answered, or the page refused one itself. */
const answered = (page: Page, line: Line, op: string, n = 1) => expect.poll(async () => (line.done[op] ?? 0) + await errors(page).count()).toBeGreaterThanOrEqual(n);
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
] as const) test(`keys pressed before the sheet of “${way}” is there: an entry in it, or it is said that they are lost`, async ({ page }) => {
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
  // The Enter ends an entry in the new sheet; the Delete after it is for nobody.
  const kept = way !== "Turn sheet into a table";
  await expect(errors(page)).toContainText(kept ? "The keys you pressed were not entered: the new sheet was not there yet." : "“lo😀st” was not entered: the table was still being made.");
  line.ms = 0;
  await expect(page.locator(".busy")).toBeHidden();
  if (kept) await expect.poll(async () => (await column(ws, (await open(page).textContent())!))[0]).toBe("lo😀st");
  else expect(JSON.stringify(await Promise.all((await ws.call("sheets")).map((s) => column(ws, s.name))))).not.toContain("lo");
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

for (const [way, sort] of [
  ["the Sort button", async (page) => { await tool(page, "Sort").click(); await pick(page, /^Sort (by|rows by|below) .*A to Z/); }],
  ["the Sort dialog", async (page) => { await tool(page, "Sort").click(); await pick(page, /^Sort…/); await page.getByRole("dialog", { name: /^Sort/ }).getByRole("button", { name: "Sort", exact: true }).click(); await expect(page.getByRole("dialog")).toHaveCount(0); }],
] as [string, (page: Page) => Promise<void>][]) for (const wait of [0, 600]) test(`a sort of a sheet from ${way} leaves the selection as it was, and the next word is for that cell (${wait} ms later)`, async ({ page }) => {
  const { ws } = await start(page, "Calc");
  for (const [r, name, n] of [[0, "Rent", "77"], [1, "Food", "88"], [2, "Bus", "99"]] as [number, string, string][]) { await put(ws, 0, r, 0, name); await put(ws, 0, r, 1, n); }
  await goToCell(page, "A2");
  await expect(bar(page)).toHaveValue("Food");
  await sort(page);
  if (wait) { await page.waitForTimeout(wait); await expect(at(page)).toHaveText("A2"); }
  await page.keyboard.type("word");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await column(ws, "Calc")).slice(0, 3)).toEqual(["Bus", "word", "Rent"]);
  await expect(at(page)).toHaveText("A3");
  await expect(errors(page)).toHaveCount(0);
});

for (const [what, rows, from, by, order, sorted] of [
  ["the second of two columns, largest first", [["Rent", "3"], ["Food", "1"], ["Bus", "2"]], "A1:B3", 1, "Largest to smallest", [["Rent", "3"], ["Bus", "2"], ["Food", "1"]]],
  ["the second of two columns, smallest first", [["Rent", "1"], ["Food", "3"], ["Bus", "2"]], "A1:B3", 1, "Smallest to largest", [["Rent", "1"], ["Bus", "2"], ["Food", "3"]]],
  ["the one in the middle of three", [["Rent", "3", "x"], ["Food", "1", "y"], ["Bus", "2", "z"]], "A1:C3", 1, "Largest to smallest", [["Rent", "3", "x"], ["Bus", "2", "z"], ["Food", "1", "y"]]],
  ["the first one", [["Alps", "3"], ["Food", "1"], ["Bus", "2"]], "A1:B3", 0, "A to Z", [["Alps", "3"], ["Bus", "2"], ["Food", "1"]]],
] as [string, string[][], string, number, string, string[][]][]) test(`a sort in the filter of a range keeps its rows together and the selection as it was (by ${what})`, async ({ page }) => {
  const { ws } = await start(page, "Calc");
  for (const [r, row] of rows.entries()) for (const [c, value] of row.entries()) await put(ws, 0, r, c, value);
  await goToCell(page, from);
  await expect(at(page)).toHaveText(from);
  const box = (await page.locator(".grid-scroller").boundingBox())!;
  await page.mouse.click(box.x + (by ? 190 : 90), box.y + 44, { button: "right" });
  await pick(page, new RegExp(`^Filter by column ${by ? "B" : "A"}`));
  await page.getByRole("button", { name: order, exact: true }).click();
  const apply = page.getByRole("button", { name: "Apply", exact: true });
  if (await apply.isVisible()) await apply.click();
  // The first row has the names of the columns.
  await expect.poll(async () => { const c = await Promise.all(rows[0].map((_, i) => column(ws, "Calc", i))); return rows.map((_, r) => c.map((x) => x[r])); }).toEqual(sorted);
  await expect(at(page)).toHaveText(from);
  await expect(errors(page)).toHaveCount(0);
});

for (const stays of [true, false]) test(`leaving the workbook while a word waits for inserted rows asks first, and the word is ${stays ? "entered when the person stays" : "given up when they leave"}`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  await put(ws, 0, 1, 1, "old");
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("old");
  const go = gate(line, ["sheet_insert_rows"]);
  await menuCommand(page, "Insert", /[Rr]ow.* above/);
  if (!stays) {
    // Also when another cell was pressed first.
    const box = (await cells(page).boundingBox())!;
    await page.mouse.click(box.x + 400, box.y + 200);
  }
  await page.keyboard.type("word");
  await page.keyboard.press("Enter");
  await menuCommand(page, "File", "All workbooks");
  const question = page.getByRole("alertdialog", { name: "Leave without this entry?" });
  await expect(question).toContainText("“word” is not entered yet");
  // The rows are there while the question is: the word still waits for the answer to it.
  go();
  await expect.poll(async () => (await column(ws, "Calc", 1))[2]).toBe("old");
  await page.waitForTimeout(300);
  await expect(question).toBeVisible();
  await question.getByRole("button", { name: stays ? "Cancel" : "Leave anyway" }).click();
  if (!stays) {
    await page.waitForURL((u) => !u.pathname.startsWith("/w/"));
    expect(await column(ws, "Calc", 1)).toEqual([null, null, "old", null, null, null]);
    return;
  }
  await expect.poll(() => column(ws, "Calc", 1)).toEqual([null, "word", "old", null, null, null]);
  await expect(at(page)).toHaveText("B3");
  await expect(errors(page)).toHaveCount(0);
});

for (const where of ["an ordinary sheet", "a table"]) test(`Escape leaves the menu of the Sort button for the button, on ${where}`, async ({ page }) => {
  if (where === "a table") await trips(page);
  else { const { ws } = await start(page, "Calc"); await put(ws, 0, 0, 0, "a"); await put(ws, 0, 1, 0, "b"); }
  for (const name of where === "a table" ? ["Sort"] : ["Sort", "Fill color"]) {
    await tool(page, name).click();
    await expect(tool(page, name)).toHaveAttribute("aria-expanded", "true");
    await page.keyboard.press("Escape");
    await expect(tool(page, name)).toHaveAttribute("aria-expanded", "false");
    await expect(tool(page, name)).toBeFocused();
  }
});

for (const seen of [false, true]) test(`an entry begun before a table's rows were there, when a row was deleted meanwhile, is ${seen ? "in the record that was shown there before" : "kept, not sent, in a sheet never shown before"}`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  await ws.call("create_table_from_query", { name: "trips", sql: "SELECT 'old' || i AS city FROM range(1, 9) r(i) ORDER BY i" });
  await expect(tab(page, "trips")).toBeVisible();
  if (seen) {
    await tab(page, "trips").click();
    await expect(bar(page)).toHaveValue("old1");
    await page.keyboard.press("ArrowDown");
    await expect(bar(page)).toHaveValue("old2");
    await tab(page, "Calc").click();
    await expect(open(page)).toHaveText("Calc");
  }
  line.hold = "sheet_table_fetch";
  await tab(page, "trips").click();
  await page.keyboard.type("mine");
  const view = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
  await ws.call("delete_rows", { view_id: view.view_id, start: 0, count: 1 });
  line.release();
  // The rows are here, as they stand now.
  await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveAttribute("aria-label", seen ? /old3/ : /old2/);
  await page.keyboard.press("Enter");
  const cities = async () => (await ws.call("fetch", { view_id: view.view_id, row_start: 0, row_count: 10, column_start: 0, column_count: 1 })).rows.map((x) => x[0]);
  if (seen) await expect.poll(async () => (await cities()).slice(0, 3)).toEqual(["mine", "old3", "old4"]);
  else {
    await expect(note(page)).toContainText("“mine”");
    expect(await cities()).not.toContain("mine");
  }
});

for (const ms of [0, 300]) for (const when of ["before the sheet is opened again", "just after"]) for (const what of ["changes the cell", "deletes the row above"]) {
  test(`a word typed over a table's cell before its rows are read never goes over the change of somebody who ${what} ${when} (answers ${ms} ms late)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    await ws.call("create_table_from_query", { name: "towns", sql: "SELECT * FROM (VALUES (1, 'oslo'), (2, 'rome'), (3, 'bern')) t(id, city) ORDER BY id" });
    const view = await ws.call("open_view", { spec: { table: "towns", sort: [], filters: [] } });
    const byId = async () => (await ws.call("fetch", { view_id: view.view_id, row_start: 0, row_count: 5, column_start: 0, column_count: 2 })).rows.map((x) => x.join(" "));
    await tab(page, "towns").click();
    await goToCell(page, "B3");
    await expect(bar(page)).toHaveValue("rome");
    await tab(page, "Calc").click();
    await expect(open(page)).toHaveText("Calc");
    line.ms = ms;
    // The rows stay away until the word is typed.
    line.hold = "sheet_table_fetch";
    const theirs = () => what === "changes the cell" ? ws.call("edit", { view_id: view.view_id, edits: [{ row: 1, column: "city", value: "theirs" }] }) : ws.call("delete_rows", { view_id: view.view_id, start: 0, count: 1 });
    if (when !== "just after") await theirs();
    await tab(page, "towns").click();
    if (when === "just after") await theirs();
    await page.keyboard.type("new", { delay: 40 });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(500);
    line.release();
    line.ms = 0;
    if (what === "changes the cell") {
      await expect(errors(page)).toContainText("omeone else changed");
      expect(await byId()).toEqual(["1 oslo", "2 theirs", "3 bern"]);
    } else {
      // In the record it was typed over, or kept and told; never in the next one.
      await expect.poll(async () => (await byId()).includes("2 new") || await note(page).isVisible()).toBe(true);
      expect(await byId()).toContain("3 bern");
      expect(await byId()).toHaveLength(2);
    }
  });
}

test("a word typed over a cell that nobody else changed is saved, though the sheet was left and its rows are not read", async ({ page }) => {
  const { line, cities } = await trips(page);
  // One's own entry, saved before the sheet is left, and an undo in between.
  await page.keyboard.type("mine");
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowUp");
  await expect.poll(cities).toEqual(["mine", "x"]);
  for (const [i, word] of ["one", "two"].entries()) {
    await tab(page, "Calc").click();
    await expect(open(page)).toHaveText("Calc");
    if (!i) { await page.keyboard.press("ControlOrMeta+z"); await expect.poll(cities).toEqual(["old", "x"]); }
    line.hold = "sheet_table_fetch";
    await tab(page, "trips").click();
    await page.keyboard.type(word);
    await page.keyboard.press("Enter");
    await page.waitForTimeout(200);
    line.release();
    await expect.poll(cities).toEqual([word, "x"]);
    await expect(at(page)).toHaveText("B3");
    await page.keyboard.press("ArrowUp");
    await expect(bar(page)).toHaveValue(word);
  }
  await expect(errors(page)).toHaveCount(0);
  await expect(note(page)).toBeHidden();
});

test("a value typed over a cell before its sheet is read again goes over no change of somebody else, and asks nothing when there is none", async ({ page }) => {
  const { ws, line } = await start(page, "Plan", "Other");
  await put(ws, 0, 1, 1, "40");
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("40");
  for (const [theirs, mine] of [["66", "55"], [null, "77"]] as [string | null, string][]) {
    await tab(page, "Other").click();
    await expect(open(page)).toHaveText("Other");
    if (theirs) await put(ws, 0, 1, 1, theirs);
    line.hold = "sheet_fetch";
    await tab(page, "Plan").click();
    await expect(selected(page)).toHaveAttribute("aria-label", "B2: loading");
    await page.keyboard.type(mine);
    await page.keyboard.press("Enter");
    await answered(page, line, "sheet_set");
    if (theirs) {
      expect((await column(ws, "Plan", 1))[1]).toBe(theirs);
      await expect(errors(page)).toContainText("omeone else changed B2");
      await errors(page).getByRole("button", { name: "Overwrite" }).click();
    }
    await expect.poll(async () => (await column(ws, "Plan", 1))[1]).toBe(mine);
    await expect(errors(page)).toHaveCount(0);
    line.release();
    await goToCell(page, "B2");
    await expect(bar(page)).toHaveValue(mine);
  }
});

// The person went to a cell far down, which the page reads only then. Nobody saw what it has.
for (const on of ["an ordinary sheet", "a table"]) for (const [what, act] of [
  ["5 and Enter before it is read", async (page) => { await page.keyboard.type("5"); await page.keyboard.press("Enter"); }],
  ["5 before it is read, and Enter after it,", async (page, line) => {
    await page.keyboard.type("5");
    line.release();
    await expect(selected(page)).toHaveAttribute("aria-label", /: theirs 901$/);
    await page.keyboard.press("Enter");
  }],
  ["Delete before it is read", (page) => page.keyboard.press("Delete")],
] as [string, (page: Page, line: Line) => Promise<void>][]) test(`${what} in row 901 of ${on} asks before it replaces what is there`, async ({ page }) => {
  const { ws, line } = await start(page, "Plan"), table = on === "a table";
  let now = async () => (await ws.call("sheet_fetch", { sheet: 0, row_start: 900, row_count: 1, column_start: 1, column_count: 1 })).rows[0]?.[0]?.[0] ?? null;
  if (table) {
    await ws.call("create_table_from_query", { name: "big", sql: "SELECT i AS id, 'theirs ' || (i + 1) AS city, CAST(NULL AS VARCHAR) AS note FROM range(1, 3001) r(i) ORDER BY i" });
    const { view_id } = await ws.call("open_view", { spec: { table: "big", sort: [], filters: [] } });
    now = async () => (await ws.call("fetch", { view_id, row_start: 899, row_count: 1, column_start: 1, column_count: 1 })).rows[0][0];
    await tab(page, "big").click();
    await expect(bar(page)).toHaveValue("1");
  } else await ws.call("sheet_set", { sheet: 0, inputs: [[0, "1"], [900, "theirs 901"], [2999, "last"]].map(([row, value]) => ({ row, column: 1, value })) });
  line.hold = table ? ["sheet_table_fetch", "fetch"] : "sheet_fetch";
  // Nothing is in the cell beside it: no question there.
  await goToCell(page, "C901");
  await expect(selected(page)).toHaveAttribute("aria-label", /^C901(, note)?: loading$/);
  await page.keyboard.type("new");
  await page.keyboard.press("Enter");
  await answered(page, line, table ? "edit" : "sheet_set");
  await expect(errors(page)).toHaveCount(0);
  await goToCell(page, "B901");
  await expect(selected(page)).toHaveAttribute("aria-label", /^B901(, city)?: loading$/);
  await act(page, line);
  await answered(page, line, table ? "edit" : "sheet_set", 2);
  expect(await now()).toBe("theirs 901");
  line.release();
  await expect(errors(page)).toContainText("omeone else changed");
});

// Nobody saw what these cells have either.
for (const on of ["an ordinary sheet", "a table"]) for (const [what, act] of [
  ["Delete", (page) => page.keyboard.press("Delete")],
  ["a paste", (page) => page.evaluate(() => {
    const data = new DataTransfer();
    data.setData("text/plain", "1\n2");
    document.activeElement!.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  })],
] as [string, (page: Page) => Promise<void>][]) test(`${what} over two cells of ${on} that are not read yet does not replace them without a word`, async ({ page }) => {
  const { ws, line } = await start(page, "Plan"), table = on === "a table";
  let now = async () => (await ws.call("sheet_fetch", { sheet: 0, row_start: 900, row_count: 2, column_start: 1, column_count: 1 })).rows.map((r) => r[0]?.[0] ?? null);
  if (table) {
    await ws.call("create_table_from_query", { name: "big", sql: "SELECT i AS id, 'theirs ' || (i + 1) AS city FROM range(1, 3001) r(i) ORDER BY i" });
    const { view_id } = await ws.call("open_view", { spec: { table: "big", sort: [], filters: [] } });
    now = async () => (await ws.call("fetch", { view_id, row_start: 899, row_count: 2, column_start: 1, column_count: 1 })).rows.map((r) => r[0] as string | null);
    await tab(page, "big").click();
    await expect(bar(page)).toHaveValue("1");
  } else await ws.call("sheet_set", { sheet: 0, inputs: [[0, "1"], [900, "theirs 901"], [901, "theirs 902"], [2999, "last"]].map(([row, value]) => ({ row, column: 1, value })) });
  line.hold = table ? ["sheet_table_fetch", "fetch"] : "sheet_fetch";
  await goToCell(page, "B901");
  await expect(selected(page)).toHaveAttribute("aria-label", /^B901(, city)?: loading$/);
  await page.keyboard.press("Shift+ArrowDown");
  await act(page);
  const sent = table ? "edit" : what === "Delete" ? "sheet_set" : "sheet_paste_cells";
  await answered(page, line, sent);
  expect(await now()).toEqual(["theirs 901", "theirs 902"]);
  line.release();
  await expect(errors(page)).not.toHaveCount(0);
});

test("a value typed over a cell that was on the screen before asks nothing when nobody changed it, also away from the cell that was selected", async ({ page }) => {
  const { ws, line } = await start(page, "Plan", "Other");
  await ws.call("sheet_set", { sheet: 0, inputs: Array.from({ length: 40 }, (_, row) => ({ row, column: 1, value: `v${row + 1}` })) });
  for (const [cell, value] of [["B24", "v24"], ["B2", "v2"]]) { await goToCell(page, cell); await expect(bar(page)).toHaveValue(value); }
  await tab(page, "Other").click();
  await expect(open(page)).toHaveText("Other");
  line.hold = "sheet_fetch";
  await tab(page, "Plan").click();
  await goToCell(page, "B24");
  await expect(selected(page)).toHaveAttribute("aria-label", "B24: loading");
  await page.keyboard.type("5");
  await page.keyboard.press("Enter");
  await answered(page, line, "sheet_set");
  await expect(errors(page)).toHaveCount(0);
  expect((await ws.call("sheet_fetch", { sheet: 0, row_start: 23, row_count: 1, column_start: 1, column_count: 1 })).rows[0][0]![0]).toBe("5");
});

test("an entry still being saved is edited before the rows of its table are there", async ({ page }) => {
  const { line, cities } = await trips(page);
  // Late answers: neither the entry nor the rows are answered when F2 is pressed, and both are at Enter.
  line.ms = 800;
  await page.keyboard.type("new");
  await tab(page, "Calc").click();
  await tab(page, "trips").click();
  await expect(bar(page)).toHaveValue("new");
  await page.keyboard.press("F2");
  await page.keyboard.type("er");
  const read = line.done.sheet_table_fetch;
  await expect.poll(() => line.done.sheet_table_fetch).toBeGreaterThan(read);
  await page.waitForTimeout(100);
  await page.keyboard.press("Enter");
  line.ms = 0;
  await expect.poll(cities).toEqual(["newer", "x"]);
  await expect(errors(page)).toHaveCount(0);
  await expect(note(page)).toBeHidden();
});

test("a double click on a tab renames also when no pointerdown came with the press", async ({ page }) => {
  await start(page, "One", "Two");
  // As a browser does that takes the first press after a drag for the end of the drag.
  await page.evaluate(() => { for (const type of ["pointerdown", "pointerup"]) window.addEventListener(type, (e) => e.stopImmediatePropagation(), true); });
  await tab(page, "Two").dblclick();
  await expect(page.getByRole("dialog", { name: "Rename sheet" })).toBeVisible();
});

test("a double click on a tab renames also when its second press comes before the first one is over", async ({ page }) => {
  await start(page, "One", "Two");
  // The order in which a browser can send them: the second press right after the first, and time before
  // it is let go. A click goes to the tab only while the one that was pressed is still there.
  await tab(page, "Two").evaluate(async (first) => {
    const { x, y, width, height } = first.getBoundingClientRect(), at = { bubbles: true, cancelable: true, view: window, clientX: x + width / 3, clientY: y + height / 2 };
    const under = () => document.elementFromPoint(at.clientX, at.clientY)!;
    const send = (to: Element, type: string, detail: number) => to.dispatchEvent(new MouseEvent(type, { ...at, detail }));
    for (const type of ["mousedown", "mouseup", "click"]) send(under(), type, 1);
    const pressed = under();
    send(pressed, "mousedown", 2);
    await new Promise((ok) => setTimeout(ok, 100));
    const now = under();
    send(now, "mouseup", 2);
    if (now === pressed) send(now, "click", 2);
  });
  await expect(page.getByRole("dialog", { name: "Rename sheet" })).toBeVisible();
});

test("a fill right after an Undo and arrows waits with the arrows, and fills the cells that they select", async ({ page }) => {
  const { ws, line } = await start(page, "One");
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "1" }, { row: 0, column: 1, value: "=A1*2" }] });
  await goToCell(page, "A5");
  await page.keyboard.type("x");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await column(ws, "One"))[4]).toBe("x");
  line.ms = 400;
  for (const key of ["ControlOrMeta+z", "ControlOrMeta+Home", "ArrowRight", "Shift+ArrowRight", "ControlOrMeta+r"]) await page.keyboard.press(key);
  await expect.poll(() => column(ws, "One", 2)).toEqual(["4", null, null, null, null, null]);
  expect(await column(ws, "One", 1)).toEqual(["2", null, null, null, null, null]);
  await expect(at(page)).toHaveText("B1:C1");
});

// CI runs one of each pair; WAITING=all runs all of them, and more in waiting.spec.ts.
for (const table of [false, true]) for (const redo of [false, true]) for (const way of ["a double press", "a press"]) for (const late of ["ms", "out"] as const) {
  if (process.env.WAITING !== "all" && (way === "a press" || (late === "out") !== (table === redo))) continue;
  test(`${way} on the cell of ${table ? "a table" : "an ordinary sheet"} during ${redo ? "Redo" : "Undo"}: what is typed is for what it holds after that (${late === "ms" ? "the answer" : "the command"} is late)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc"), name = table ? "towns" : "Calc";
    if (table) await ws.call("create_table_from_query", { name, sql: "SELECT * FROM (VALUES ('a', 'k'), ('old', 'l')) t(city, note)" });
    else await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 2, column: 0, value: "old" }] });
    const held = async () => (table ? (await ws.call("query", { sql: "SELECT city FROM towns WHERE note = 'l'" })).rows[0][0] : (await column(ws, name))[2]);
    if (table) await tab(page, name).click();
    await goToCell(page, "A3");
    await expect(bar(page)).toHaveValue("old");
    await page.keyboard.type("new");
    await page.keyboard.press("Enter");
    await expect.poll(held).toBe("new");
    await page.keyboard.press("ArrowUp");
    if (redo) { await page.keyboard.press("ControlOrMeta+z"); await expect.poll(held).toBe("old"); await expect(bar(page)).toHaveValue("old"); }
    await page.waitForTimeout(500);
    line[late] = 300;
    await page.keyboard.press(redo ? "ControlOrMeta+Shift+z" : "ControlOrMeta+z");
    const b = (await cells(page).boundingBox())!, [x, y] = [b.x + 90, b.y + 36 + 2 * 24];
    if (way === "a press") await page.mouse.click(x, y); else await page.mouse.dblclick(x, y);
    await page.keyboard.type(way === "a press" ? "zz" : "+x");
    await page.keyboard.press("Enter");
    await expect.poll(held).toBe(way === "a press" ? "zz" : `${redo ? "new" : "old"}+x`);
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });
}

const cells = (page: Page) => page.locator(".grid-host[role=grid], [role=grid]").first();
const tool = (page: Page, name: string | RegExp) => page.getByRole("toolbar", { name: "Workbook tools" }).getByRole("button", typeof name === "string" ? { name, exact: true } : { name });

for (const [what, press, then] of [
  ["Insert row above in the menu bar", (page) => menuCommand(page, "Insert", /[Rr]ow.* above/), ["word", "old", null]],
  ["Clear contents in the menu bar", (page) => menuCommand(page, "Edit", "Clear contents"), ["word", null, null]],
  ["Undo in the menu bar", (page) => menuCommand(page, "Edit", /^Undo/), null],
  ["Undo in the toolbar", (page) => tool(page, "Undo").click(), null],
  ["Bold in the toolbar", (page) => tool(page, "Bold").click(), ["word", null, null]],
  ["Percent in a menu of the toolbar", async (page) => { await tool(page, /^Number format/).click(); await page.getByRole("menuitemradio", { name: /^Percent/ }).or(page.getByRole("menuitem", { name: /^Percent/ })).first().click(); }, ["word", null, null]],
  ["a fill colour", async (page) => { await tool(page, "Fill color").click(); await page.getByRole("button", { name: "Pale gray" }).click(); }, ["word", null, null]],
] as [string, (page: Page) => Promise<void>, (string | null)[] | null][]) for (const ms of [0, 300]) test(`what is typed after ${what} is for the cell (answers ${ms} ms late)`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  await goToCell(page, "B2");
  await page.keyboard.type("old");
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowUp");
  await expect.poll(async () => (await column(ws, "Calc", 1))[1]).toBe("old");
  await expect(page.getByText("Saved", { exact: true }).first()).toBeVisible();
  line.ms = ms;
  await press(page);
  await expect(cells(page)).toBeFocused();
  // The change is there: what is typed next is not a second one on its way.
  if (what.startsWith("Insert")) await expect.poll(async () => (await column(ws, "Calc", 1))[2]).toBe("old");
  if (!then) await expect.poll(async () => (await column(ws, "Calc", 1))[1]).toBeNull();
  await page.waitForTimeout(ms * 3 + 100);
  await page.keyboard.type("word");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await column(ws, "Calc", 1)).slice(1, 4)).toEqual(then ?? ["word", null, null]);
  await expect(errors(page)).toHaveCount(0);
  await expect(page.locator(".menu")).toHaveCount(0);
});

test("rows inserted in a table, and a sort from the toolbar, give the keyboard back to the cells", async ({ page }) => {
  const { cities } = await trips(page);
  await menuCommand(page, "Edit", "Insert table rows above");
  await expect(cells(page)).toBeFocused();
  await expect.poll(cities).toEqual([null, "old", "x"]);
  await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveAttribute("aria-label", /empty/);
  await page.keyboard.type("word");
  await page.keyboard.press("Enter");
  await expect.poll(cities).toEqual(["word", "old", "x"]);
  await expect(bar(page)).toHaveValue("old");
  await menuCommand(page, "Edit", "Delete table rows");
  await expect(cells(page)).toBeFocused();
  await expect.poll(cities).toEqual(["word", "x"]);
  await tool(page, "Sort").click();
  await page.getByRole("menuitem", { name: /^city: / }).or(page.getByRole("menuitemradio", { name: /^city: / })).first().click();
  await expect(cells(page)).toBeFocused();
});

/** Choose an item of the menu that is open now, however it is marked: with a key, as a pointer on its
 *  way over the menu can close the submenu that it is in. */
const pick = async (page: Page, name: RegExp) => (await menuItem(page, name)).first().press("Enter");

// Typed before the command is answered: the answer is held until the words are typed, or comes at once.
for (const how of ["before the answer", "at once"]) {
  const during = async (page: Page, line: Line, op: string, press: () => Promise<void>, ...words: string[]) => {
    const go = how === "at once" ? () => {} : gate(line, [op]);
    await press();
    for (const word of words) { await page.keyboard.type(word); await page.keyboard.press("Enter"); }
    if (how !== "at once") await page.waitForTimeout(300);
    go();
  };
  const quiet = async (page: Page) => { await expect(errors(page)).toHaveCount(0); await expect(note(page)).toBeHidden(); };

  for (const [way, press] of [
    ["the Edit menu", (page) => menuCommand(page, "Edit", "Insert table rows above")],
    ["the menu of the record", async (page) => { await page.keyboard.press("Shift+F10"); await pick(page, /^Insert row above/); }],
  ] as [string, (page: Page) => Promise<void>][]) test(`words typed ${how} after rows are inserted in a table from ${way} are in the new row and the next one`, async ({ page }) => {
    const { line, cities } = await trips(page);
    await during(page, line, "insert_rows", () => press(page), "word");
    await expect.poll(cities).toEqual(["word", "old", "x"]);
    await expect(at(page)).toHaveText("B3");
    await quiet(page);
  });

  for (const [way, press] of [
    ["the Edit menu", (page) => menuCommand(page, "Edit", "Delete table rows")],
    ["the menu of the record", async (page) => { await page.keyboard.press("Shift+F10"); await pick(page, /^Delete row/); }],
  ] as [string, (page: Page) => Promise<void>][]) test(`a word typed ${how} after a record is deleted from ${way} is in the one that is selected then`, async ({ page }) => {
    const { line, cities } = await trips(page);
    await during(page, line, "delete_rows", () => press(page), "word");
    await expect.poll(cities).toEqual(["word"]);
    await quiet(page);
  });

  test(`both words typed ${how} after a sort of a table are in the first two rows of the new order`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    await ws.call("create_table_from_query", { name: "towns", sql: "SELECT * FROM (VALUES (1, 'oslo'), (2, 'rome'), (3, 'bern')) t(id, city) ORDER BY id" });
    const view = await ws.call("open_view", { spec: { table: "towns", sort: [], filters: [] } });
    const byId = async () => (await ws.call("fetch", { view_id: view.view_id, row_start: 0, row_count: 5, column_start: 0, column_count: 2 })).rows.map((x) => x.join(" ")).sort();
    await tab(page, "towns").click();
    await goToCell(page, "B2");
    await expect(bar(page)).toHaveValue("oslo");
    await tool(page, "Sort").click();
    await during(page, line, "table_view_set", () => pick(page, /^city: .*Z.*A/), "aaa", "bbb");
    // Rome, oslo, bern: the first two are typed over.
    await expect.poll(byId).toEqual(["1 bbb", "2 aaa", "3 bern"]);
    await quiet(page);
  });

  for (const [way, undo] of [["the Edit menu", (page) => menuCommand(page, "Edit", /^Undo/)], ["the keys", (page) => page.keyboard.press("ControlOrMeta+z")]] as [string, (page: Page) => Promise<void>][]) {
    test(`a word typed ${how} after inserted rows of a table are undone from ${way} is in the record that is there then`, async ({ page }) => {
      const { line, cities } = await trips(page);
      await menuCommand(page, "Edit", "Insert table rows above");
      await expect.poll(cities).toEqual([null, "old", "x"]);
      await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveAttribute("aria-label", /empty/);
      await during(page, line, "step_undo", () => undo(page), "word");
      await expect.poll(cities).toEqual(["word", "x"]);
      await quiet(page);
    });

    test(`a word typed ${how} after an inserted row of a sheet is undone from ${way} is in the selected cell`, async ({ page }) => {
      const { ws, line } = await start(page, "Calc");
      await put(ws, 0, 1, 1, "old");
      await put(ws, 0, 2, 1, "next");
      await goToCell(page, "B2");
      await expect(bar(page)).toHaveValue("old");
      await menuCommand(page, "Insert", /[Rr]ow.* above/);
      await expect(bar(page)).toHaveValue("");
      await expect.poll(() => column(ws, "Calc", 1)).toEqual([null, null, "old", "next", null, null]);
      await during(page, line, "step_undo", () => undo(page), "word");
      await expect.poll(() => column(ws, "Calc", 1)).toEqual([null, "word", "next", null, null, null]);
      await quiet(page);
    });
  }

  for (const [what, op, press, after] of [
    ["a row is inserted above", "sheet_insert_rows", (page) => menuCommand(page, "Insert", /[Rr]ow.* above/), [[null, null, null], [null, "word", null], [null, "old", "side"]]],
    ["a column is inserted at the left", "sheet_insert_columns", (page) => menuCommand(page, "Insert", /[Cc]olumn.* left/), [[null, null, null], [null, "word", "old"], [null, null, null]]],
    ["a row is inserted above from its own menu", "sheet_insert_rows", async (page) => { await page.keyboard.press("Shift+F10"); await pick(page, /^Insert row above/); }, [[null, null, null], [null, "word", null], [null, "old", "side"]]],
    ["the row is deleted", "sheet_delete_rows", async (page) => { await page.keyboard.press("Shift+F10"); await pick(page, /^Delete row/); }, [[null, null, null], [null, "word", null], [null, null, null]]],
  ] as [string, string, (page: Page) => Promise<void>, (string | null)[][]][]) test(`a word typed ${how} after ${what} on a sheet is in the selected cell, and nobody is blamed`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    await put(ws, 0, 1, 1, "old");
    await put(ws, 0, 1, 2, "side");
    await goToCell(page, "B2");
    await expect(bar(page)).toHaveValue("old");
    await during(page, line, op, () => press(page), "word");
    await expect.poll(async () => { const c = await Promise.all([0, 1, 2].map((i) => column(ws, "Calc", i))); return [0, 1, 2].map((r) => c.map((x) => x[r])); }).toEqual(after);
    await quiet(page);
  });
}

/** The table costs, with the cost of Rent selected. `tax`: somebody else puts a record in above Food. */
async function costs(page: Page) {
  const all = await start(page, "Calc"), { ws } = all;
  await ws.call("create_table_from_query", { name: "costs", sql: "SELECT * FROM (VALUES ('Rent', 10), ('Food', 20), ('Gas', 30)) v(item, cost)" });
  await tab(page, "costs").click();
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("10");
  const { view_id } = await ws.call("open_view", { spec: { table: "costs", sort: [], filters: [] } });
  return { ...all, now: async () => (await ws.call("fetch", { view_id, row_start: 0, row_count: 10, column_start: 0, column_count: 2 })).rows.map((x: unknown[]) => x.join(" ")),
    tax: async () => {
      await ws.call("insert_rows", { view_id, at: 1, count: 1 });
      await ws.call("edit", { view_id, edits: [{ row: 1, column: "item", value: "Tax" }, { row: 1, column: "cost", value: "99" }] });
    } };
}

test("Delete row in the menu of a record deletes that one, also when somebody else puts one in above while the menu is open", async ({ page }) => {
  const { now, tax } = await costs(page);
  await goToCell(page, "B4");
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 30");
  await page.keyboard.press("Shift+F10");
  const remove = await menuItem(page, /^Delete row/);
  await tax();
  // The page has read it: Food is in the row where Gas was.
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 20");
  await remove.first().press("Enter");
  await expect.poll(async () => (await now()).length).toBe(3);
  expect(await now()).toEqual(["Rent 10", "Tax 99", "Food 20"]);
});

test("Clear contents in the menu of a record empties that one, also when somebody else puts one in above while the menu is open", async ({ page }) => {
  const { now, tax } = await costs(page);
  await goToCell(page, "B4");
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 30");
  await page.keyboard.press("Shift+F10");
  const clear = await menuItem(page, /^Clear contents/);
  await tax();
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 20");
  await clear.first().press("Enter");
  await expect.poll(now).toEqual(["Rent 10", "Tax 99", "Food 20", "Gas "]);
});

test("Insert row above in the menu of a record puts one in above that one, also when somebody else puts one in above while the menu is open", async ({ page }) => {
  const { now, tax } = await costs(page);
  await goToCell(page, "B4");
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 30");
  await page.keyboard.press("Shift+F10");
  const insert = await menuItem(page, /^Insert row above/);
  await tax();
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 20");
  await insert.first().press("Enter");
  await expect.poll(now).toEqual(["Rent 10", "Tax 99", "Food 20", " ", "Gas 30"]);
  await expect(errors(page)).toHaveCount(0);
});

test("Delete table rows in the Edit menu deletes the record that was selected when the menu was opened", async ({ page }) => {
  const { now, tax } = await costs(page);
  await goToCell(page, "B4");
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 30");
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "Edit", exact: true }).click();
  const remove = page.getByRole("menu", { name: "Edit" }).getByRole("menuitem", { name: /^Delete table rows/ });
  await expect(remove).toBeVisible();
  await tax();
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 20");
  await remove.click();
  await expect.poll(async () => (await now()).length).toBe(3);
  expect(await now()).toEqual(["Rent 10", "Tax 99", "Food 20"]);
});

// It acts on the row of Gas, or changes nothing and says so. Never on another row.
for (const item of ["Delete row", "Clear contents"]) test(`${item} in the menu of a row of an ordinary sheet does not take another row when somebody else puts one in above while the menu is open`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  for (const [r, name] of ["Rent", "Food", "Gas"].entries()) await put(ws, 0, r, 0, name);
  await goToCell(page, "A3");
  await expect(selected(page)).toHaveAttribute("aria-label", "A3: Gas");
  await page.keyboard.press("Shift+F10");
  const act = await menuItem(page, new RegExp(`^${item}`));
  await ws.call("sheet_insert_rows", { sheet: 0, at: 1, count: 1 });
  await expect(selected(page)).toHaveAttribute("aria-label", "A3: Food");
  await act.first().press("Enter");
  await answered(page, line, item === "Delete row" ? "sheet_delete_rows" : "sheet_set");
  const left = (await column(ws, "Calc")).filter(Boolean);
  expect(left.slice(0, 2)).toEqual(["Rent", "Food"]);
  if (left.includes("Gas")) await expect(errors(page)).not.toHaveCount(0);
});

test("Delete column in the menu of a column does not take another column when somebody else puts one in to the left while the menu is open", async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  for (const [c, name] of ["Rent", "Food", "Gas"].entries()) await put(ws, 0, 0, c, name);
  await goToCell(page, "C1");
  await expect(selected(page)).toHaveAttribute("aria-label", "C1: Gas");
  await page.locator(".grid-scroller").click({ button: "right", position: { x: 300, y: 12 } });
  await expect(selected(page).first()).toHaveAttribute("aria-label", "C1: Gas");
  const remove = await menuItem(page, /^Delete column/);
  await ws.call("sheet_insert_columns", { sheet: 0, at: 1, count: 1 });
  await expect(selected(page).first()).toHaveAttribute("aria-label", "C1: Food");
  await remove.first().press("Enter");
  await answered(page, line, "sheet_delete_columns");
  const left = (await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 1, column_count: 6 })).rows[0].map((x) => x?.[0]).filter(Boolean);
  expect(left.slice(0, 2)).toEqual(["Rent", "Food"]);
  if (left.includes("Gas")) await expect(errors(page)).not.toHaveCount(0);
});

/** The rows of the first sheet that are hidden. */
const hidden = async (ws: WsClient): Promise<number[]> =>
  (await ws.call("sheet_layout", { sheet: 0 })).rows.filter((x: { hidden: boolean }) => x.hidden).map((x: { index: number }) => x.index);

test("Hide row in the Format menu hides no other row when somebody else puts one in above while the menu is open", async ({ page }) => {
  const { ws } = await start(page, "Calc");
  for (const [r, name] of ["Rent", "Food", "Gas"].entries()) await put(ws, 0, r, 0, name);
  await goToCell(page, "A3");
  await expect(selected(page)).toHaveAttribute("aria-label", "A3: Gas");
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "Format", exact: true }).click();
  const hide = await menuItem(page, /^Hide row/);
  await ws.call("sheet_insert_rows", { sheet: 0, at: 1, count: 1 });
  await expect(selected(page)).toHaveAttribute("aria-label", "A3: Food");
  await hide.first().press("Enter");
  // The server is not told how the rows lay. So the page looks itself.
  await expect(errors(page)).toContainText("Nothing was changed");
  expect(await hidden(ws)).toEqual([]);
});

for (const [item, left, gone] of [
  ["Clear contents", ["Rent", "Food", null, "Water", null, null], []],
  ["Delete row", ["Rent", "Food", "Water", null, null, null], []],
  ["Hide row", ["Rent", "Food", "Gas1", "Water", null, null], [2]],
] as [string, (string | null)[], number[]][]) test(`${item} in a menu is done when somebody else changed only a value while the menu was open`, async ({ page }) => {
  const { ws } = await start(page, "Calc");
  for (const [r, text] of ["Rent", "Food", '="Gas"&D1', "Water"].entries()) await put(ws, 0, r, 0, text);
  await goToCell(page, "A3");
  await expect(selected(page)).toHaveAttribute("aria-label", /^A3: Gas\b/);
  await page.keyboard.press("Shift+F10");
  const act = await menuItem(page, new RegExp(`^${item}`));
  await put(ws, 0, 0, 3, "1");
  // The page has read it.
  await expect(selected(page)).toHaveAttribute("aria-label", /^A3: Gas1\b/);
  await act.first().press("Enter");
  await expect.poll(async () => [await column(ws, "Calc"), await hidden(ws)]).toEqual([left, gone]);
  await expect(errors(page)).toHaveCount(0);
});

test("commands of the menu, one after another, are not stopped by the person's own changes", async ({ page }) => {
  const { ws } = await start(page, "Calc");
  const choose = async (name: RegExp) => { await page.keyboard.press("Shift+F10"); await (await menuItem(page, name)).first().press("Enter"); };
  for (let r = 0; r < 6; r++) await put(ws, 0, r, 0, `v${r + 1}`);
  await goToCell(page, "A2");
  await expect(selected(page)).toHaveAttribute("aria-label", "A2: v2");
  for (let i = 0; i < 2; i++) await choose(/^Delete row/);
  await expect.poll(() => column(ws, "Calc")).toEqual(["v1", "v4", "v5", "v6", null, null]);
  for (let i = 0; i < 2; i++) await choose(/^Insert row above/);
  await expect.poll(() => column(ws, "Calc")).toEqual(["v1", null, null, "v4", "v5", "v6"]);
  await page.keyboard.type("new");
  await page.keyboard.press("Enter");
  await expect.poll(() => column(ws, "Calc")).toEqual(["v1", "new", null, "v4", "v5", "v6"]);
  await choose(/^Hide row/);
  await expect.poll(() => hidden(ws)).toEqual([2]);
  await menuCommand(page, "Edit", /^Undo/);
  await expect.poll(() => hidden(ws)).toEqual([]);
  await expect(errors(page)).toHaveCount(0);
  await expect(page.locator(".grid-note")).toBeHidden();
});

for (const [what, press, after] of [
  ["a fill from Food to Gas", async (page) => { await page.keyboard.press("Shift+ArrowDown"); await page.keyboard.press("ControlOrMeta+d"); }, ["Food 20", "Gas 20"]],
  ["Delete table rows on Gas", async (page) => { await page.keyboard.press("ArrowDown"); await menuCommand(page, "Edit", "Delete table rows"); }, ["Food 20"]],
] as [string, (page: Page) => Promise<void>, string[]][]) test(`${what} that waits for an entry changes the same records when somebody else puts one in above meanwhile`, async ({ page }) => {
  const { line, now, tax } = await costs(page);
  line.hold = "edit";
  await page.keyboard.type("11");
  await page.keyboard.press("Enter");
  await press(page);
  await tax();
  // The page has read it: Food is in the row where Gas was.
  await expect(selected(page)).toHaveAttribute("aria-label", "B4, cost: 20");
  line.release();
  await expect.poll(now).toEqual(["Rent 11", "Tax 99", ...after]);
});

test("keys that wait for inserted rows are corrected, end at a press on another cell, and are told when another sheet is opened", async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Other");
  await goToCell(page, "B2");
  let go = gate(line, ["sheet_insert_rows"]);
  await menuCommand(page, "Insert", /[Rr]ow.* above/);
  await page.keyboard.type("wos");
  await page.keyboard.press("Backspace");
  await page.keyboard.type("rd");
  await page.keyboard.press("Tab");
  await page.keyboard.type("two");
  await expect(page.locator(".busy")).toHaveText("What you type is entered when the rows are there: “word two”");
  go();
  await expect(editor(page)).toHaveValue("two");
  await expect(at(page)).toHaveText("C2");
  await expect(page.locator(".busy")).toBeHidden();
  await page.keyboard.press("Enter");
  await expect.poll(async () => [(await column(ws, "Calc", 1))[1], (await column(ws, "Calc", 2))[1]]).toEqual(["word", "two"]);
  await expect(errors(page)).toHaveCount(0);
  // For the cell that was selected, as when nothing waits; the press is for a row that moved.
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("word");
  const box = (await cells(page).boundingBox())!;
  go = gate(line, ["sheet_insert_rows"]);
  await menuCommand(page, "Insert", /[Rr]ow.* above/);
  await page.keyboard.type("kept");
  await page.mouse.click(box.x + 400, box.y + 200);
  go();
  await expect.poll(async () => (await column(ws, "Calc", 1)).slice(1, 3)).toEqual(["kept", "word"]);
  await expect(editor(page)).toBeHidden();
  // What is there now is selected, and never the cell that the person left.
  await expect(at(page)).not.toHaveText("B2");
  await page.waitForTimeout(1100);
  // Nor for another sheet.
  await goToCell(page, "B2");
  go = gate(line, ["sheet_insert_rows"]);
  await menuCommand(page, "Insert", /[Rr]ow.* above/);
  await page.keyboard.type("gone");
  await tab(page, "Other").click();
  await expect(errors(page).filter({ hasText: "“gone” was not entered" })).toHaveCount(1);
  go();
  await page.keyboard.type("here");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await column(ws, "Other")).filter(Boolean).length + (await column(ws, "Other", 1)).filter(Boolean).length).toBe(1);
});

test("keys on the toolbar stay on it, and Escape leaves a menu for its button", async ({ page }) => {
  await start(page, "Calc");
  await tool(page, "Bold").focus();
  await page.keyboard.press("Enter");
  await expect(tool(page, "Bold")).toHaveAttribute("aria-pressed", "true");
  await expect(tool(page, "Bold")).toBeFocused();
  // Pressed with the pointer before, walked with the keys now.
  await tool(page, "Bold").click();
  await expect(cells(page)).toBeFocused();
  await tool(page, "Bold").focus();
  await page.keyboard.press("Space");
  await expect(tool(page, "Bold")).toBeFocused();
  const edit = page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "Edit", exact: true });
  await edit.click();
  await expect(page.getByRole("menu", { name: "Edit" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(edit).toBeFocused();
  // A command chosen with the keys goes to the cells too.
  await page.keyboard.type("before");
  await page.keyboard.press("ArrowDown");
  await (page.getByRole("menuitem", { name: /^Clear contents/ })).focus();
  await page.keyboard.press("Enter");
  await expect(cells(page)).toBeFocused();
});

for (const ms of [0, 300]) test(`a word typed right after a sort chosen at a column's name does not rename the column (${ms} ms)`, async ({ page }) => {
  const { ws, line, cities } = await trips(page);
  await goToCell(page, "B1");
  await page.keyboard.press("Shift+F10");
  const go = gate(line, ["table_view_set"]);
  line.out = ms;
  await page.getByRole("menu").getByRole("menuitem", { name: /Z to A|Z → A/ }).or(page.getByRole("menu").getByRole("menuitemradio", { name: /Z to A|Z → A/ })).first().click();
  await page.keyboard.type("word");
  await page.keyboard.press("Enter");
  go();
  // The word is in the record that is first in the new order: X was.
  await expect.poll(async () => [...await cities()].sort()).toEqual(["old", "word"]);
  const { tables } = (await ws.call("sheets")).find((s) => s.name === "trips")!;
  expect(tables![0].columns.map((c) => c.name)).toEqual(["id", "city"]);
  await expect(errors(page)).toHaveCount(0);
});

test("Correct shows the cell first when rows were deleted above it, and writes over nothing", async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  for (const [r, name, n] of [[0, "Top", "1"], [1, "Rent", "77"], [2, "Food", "88"]] as [number, string, string][]) { await put(ws, 0, r, 0, name); await put(ws, 0, r, 1, n); }
  await goToCell(page, "B2");
  await expect(bar(page)).toHaveValue("77");
  const go = gate(line, ["sheet_set"], async () => { await ws.call("sheet_delete_rows", { sheet: 0, at: 0, count: 1, layout: (await ws.call("sheets"))[0].layout }); });
  await page.keyboard.type("900");
  await page.keyboard.press("Enter");
  go();
  await expect(note(page)).toContainText("Calc!B2, “900”");
  await goToCell(page, "A1");
  await note(page).getByRole("button", { name: "Correct Calc!B2" }).click();
  await expect(at(page)).toHaveText("B2");
  await expect(bar(page)).toHaveValue("88");
  await expect(editor(page)).toBeHidden();
  await expect(cells(page)).toBeFocused();
  await expect(note(page)).toContainText("“900”");
  await expect(note(page)).toContainText("B2 may be another cell now. Select the right one.");
  await page.keyboard.press("ArrowUp");
  await expect(bar(page)).toHaveValue("77");
  await note(page).getByRole("button", { name: "Put it in the selected cell" }).click();
  await expect(editor(page)).toHaveValue("900");
  await expect(note(page)).toBeHidden();
  await page.keyboard.press("Enter");
  await expect.poll(() => column(ws, "Calc", 1)).toEqual(["900", "88", null, null, null, null]);
});

test("a cell in a new row whose first cell was refused says that, and not the row above", async ({ page }) => {
  const { line, cities } = await trips(page);
  await goToCell(page, "A4");
  const go = gate(line, ["edit"]);
  await page.keyboard.type("word");
  await page.keyboard.press("Tab");
  await page.keyboard.type("Rome");
  await page.keyboard.press("Enter");
  go();
  await expect(note(page)).toContainText("trips!B4, “Rome”");
  await expect(note(page)).toContainText("the entry made just before it in the same new row was not saved");
  expect(await cities()).toEqual(["old", "x"]);
});

test("a fill that is refused after a sheet was copied names no other sheet", async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Other");
  await tab(page, "Other").click();
  await page.keyboard.type("1");
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowUp");
  await expect.poll(async () => (await column(ws, "Other"))[0]).toBe("1");
  const go = gate(line, ["sheet_fill"], async () => { await ws.call("sheet_duplicate", { sheet: 0 }); });
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("ControlOrMeta+d");
  go();
  await expect(errors(page)).toContainText("rows, columns or cells of the sheet were inserted, deleted or moved");
  await expect(errors(page)).not.toContainText("(1)");
});

for (const ms of [0, 300]) test(`a click in the bar right after Delete starts from the empty cell (${ms} ms)`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  await put(ws, 0, 0, 0, "old");
  await expect(bar(page)).toHaveValue("old");
  const go = gate(line, ["sheet_set"]);
  line.out = ms;
  await page.keyboard.press("Delete");
  await bar(page).click();
  await page.keyboard.type("x");
  await page.keyboard.press("Enter");
  go();
  await expect.poll(async () => (await column(ws, "Calc"))[0]).toBe("x");
  await expect(errors(page)).toHaveCount(0);
  await expect(note(page)).toBeHidden();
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

  for (const way of ["F2", "a double click", "a click in the bar", "a click in the bar and End", "typing over"]) test(`${way} in a table straight after its sheet is opened is for that cell (answers ${ms} ms late)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    await ws.call("create_table_from_query", { name: "trips", sql: "SELECT i::INTEGER AS id, 'old' || i AS city FROM range(1, 9) r(i) ORDER BY i" });
    const view = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
    const cities = async () => (await ws.call("fetch", { view_id: view.view_id, row_start: 0, row_count: 10, column_start: 1, column_count: 1 })).rows.map((x) => x[0]);
    await tab(page, "trips").click();
    await goToCell(page, "B2");
    await expect(bar(page)).toHaveValue("old1");
    await page.keyboard.press("F2");
    const cell = (await editor(page).boundingBox())!;
    await page.keyboard.press("Escape");
    const field = way.includes("bar") ? bar(page) : editor(page), typed = way === "typing over";
    // Once with a look at the field before Enter, once without.
    for (const [i, text] of (typed ? ["new", "newer"] : ["x", "y"]).entries()) {
      line.ms = 0;
      await tab(page, "Calc").click();
      await expect(open(page)).toHaveText("Calc");
      line.ms = ms;
      await tab(page, "trips").click();
      if (way === "F2") await page.keyboard.press("F2");
      else if (way === "a double click") await page.mouse.dblclick(cell.x + 20, cell.y + 10);
      else if (!typed) await bar(page).click();
      if (way.endsWith("End")) await page.keyboard.press("End");
      await page.keyboard.type(text, { delay: 60 });
      const now = typed ? text : i ? "old1xy" : "old1x";
      if (!i) {
        await expect(field).toHaveValue(now, { timeout: 20_000 });
        await expect(field).toBeFocused();
      }
      await page.keyboard.press("Enter");
      await expect.poll(async () => (await cities())[0], { timeout: 30_000 }).toBe(now);
      line.ms = 0;
      await expect(at(page)).toHaveText("B3");
      await page.keyboard.press("ArrowUp");
      await expect(bar(page)).toHaveValue(now);
    }
    expect((await cities()).slice(1)).toEqual([2, 3, 4, 5, 6, 7, 8].map((n) => `old${n}`));
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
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
  // Its cell is shown first, and the text goes there when the person says so: with the keys alone.
  await expect(cells(page)).toBeFocused();
  await expect(open(page)).toHaveText("Calc");
  await page.keyboard.press("F6");
  await expect(note(page).getByRole("button", { name: "Put it in the selected cell" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(editor(page)).toBeFocused();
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

// The entry is saved, and the page still shows it as it was typed: the server has it in another way.
for (const on of ["a table", "an ordinary sheet"]) for (const [first, second, stored] of on === "a table" ? [["2026-1-2", "2026-3-4", "2026-03-04"], ["7.50", "8.50", "8.5"]] : [["1/2/2026", "3/4/2026", "2026-03-04"], ["$5", "$6", "6"], ["50%", "60%", "0.6"]]) for (const theirs of [false, true])
  test(`${second} over ${first} that is saved but not read again, on ${on}: ${theirs ? "somebody else's change of it stays" : "it is no change of somebody else"}`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc"), table = on === "a table";
    let now = async () => String((await column(ws, "Calc"))[0]), other = () => put(ws, 0, 0, 0, "theirs");
    if (table) {
      const kind = first.includes("-") ? "DATE '2025-01-01'" : "1.5::DOUBLE";
      await ws.call("create_table_from_query", { name: "sums", sql: `SELECT * FROM (VALUES (${kind}), (${kind})) v(x)` });
      await tab(page, "sums").click();
      await goToCell(page, "A2");
      await expect(bar(page)).not.toHaveValue("");
      const view = await ws.call("open_view", { spec: { table: "sums", sort: [], filters: [] } });
      now = async () => String((await ws.call("fetch", { view_id: view.view_id, row_start: 0, row_count: 1, column_start: 0, column_count: 1 })).rows[0][0]);
      other = () => ws.call("edit", { view_id: view.view_id, edits: [{ row: 0, column: "x", value: first.includes("-") ? "2020-01-01" : "9" }] });
    }
    // What the page reads after the entry comes only when the next one is made.
    line.hold = table ? "fetch" : "sheet_fetch";
    await page.keyboard.type(first);
    await page.keyboard.press("Enter");
    await expect.poll(() => line.done[table ? "edit" : "sheet_set"]).toBe(1);
    await expect(page.getByText("Saved", { exact: true }).first()).toBeVisible();
    if (theirs) await other();
    await page.keyboard.press("ArrowUp");
    await page.keyboard.type(second);
    await page.keyboard.press("Enter");
    await page.waitForTimeout(200);
    line.release();
    if (theirs) {
      await expect(note(page).or(errors(page)).filter({ visible: true }).first()).toBeVisible();
      await page.waitForTimeout(500);
      expect(await now()).toMatch(/^(theirs|9|2020-01-01)/);
      return;
    }
    await expect.poll(now).not.toMatch(/^(1\/2\/2026|2026-0?1-0?2|2025|1\.5|7\.5|\$?5|50%|0\.5)/);
    await expect.poll(now).toMatch(new RegExp(`^(${second.replace("$", "\\$")}|${stored})`));
    await expect(note(page)).toBeHidden();
    await expect(errors(page)).toHaveCount(0);
  });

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
      // The second entry is made before the first is answered, however slow the keys are.
      line.hold = "sheet_set";
      await page.keyboard.type(first);
      await page.keyboard.press("Enter");
      await page.keyboard.press("ArrowUp");
      await page.keyboard.type("two");
      await page.keyboard.press("Enter");
      line.release();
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
  // The second entry is made before the first is answered, however slow the keys are.
  line.hold = "sheet_set";
  await page.keyboard.type("$5");
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowUp");
  await page.keyboard.type("two");
  await page.keyboard.press("Enter");
  line.release();
  await expect(note(page)).toContainText("Calc!A1, “two”");
  await page.waitForTimeout(300);
  expect(sets).toBe(1);
  expect((await column(ws, "Calc"))[0]).not.toBe("two");
});

test("an entry over one that the person took back at the question of a rule is checked against what was there before", async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [], validations: [{ area: { row: 0, column: 0, rows: 5, columns: 1 }, kind: "whole", min: 1, max: 5, warn: true, alert: "warning", title: "", message: "" }] } });
  // The page has read the rule once it asks.
  const asked = page.getByRole("button", { name: "Edit again" });
  await expect(async () => {
    await goToCell(page, "A5");
    await page.keyboard.type("9");
    await page.keyboard.press("Enter");
    await expect(asked).toBeVisible({ timeout: 1000 });
  }).toPass();
  await page.keyboard.press("Escape");
  await expect(asked).toBeHidden();
  await goToCell(page, "A1");
  const go = gate(line, ["sheet_set"]);
  for (const t of ["1", "9", "3"]) { await page.keyboard.type(t); await page.keyboard.press("Enter"); await page.keyboard.press("ArrowUp"); }
  go();
  await expect(asked).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(asked).toBeHidden();
  await expect.poll(async () => (await column(ws, "Calc"))[0]).toBe("3");
  await expect(note(page)).toBeHidden();
  await expect(errors(page)).toHaveCount(0);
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

for (const ms of [0, 300]) {
  for (const where of ["the cell", "the formula bar"]) for (const change of ["a row added above", "a row deleted above", "its own row deleted", "a column added before it"]) {
    test(`text typed in ${where} is not saved in another cell after ${change} (${ms} ms)`, async ({ page }) => {
      const { ws, line } = await start(page, "Calc");
      for (let r = 0; r < 5; r++) await put(ws, 0, r, 1, `row ${r + 1}`);
      await goToCell(page, "B3");
      await expect(bar(page)).toHaveValue("row 3");
      if (where === "the formula bar") { await bar(page).click(); await page.keyboard.press("End"); }
      else await page.keyboard.press("F2");
      await page.keyboard.type(" mine");
      const at = { sheet: 0, count: 1, layout: (await ws.call("sheets"))[0].layout }, read = line.done.sheets ?? 0;
      if (change === "a row added above") await ws.call("sheet_insert_rows", { ...at, at: 0 });
      else if (change === "a column added before it") await ws.call("sheet_insert_columns", { ...at, at: 0 });
      else await ws.call("sheet_delete_rows", { ...at, at: change === "a row deleted above" ? 0 : 2 });
      // The page has heard of it.
      await expect.poll(() => line.done.sheets ?? 0).toBeGreaterThan(read);
      line.out = ms;
      await page.keyboard.press("Enter");
      await expect(note(page)).toContainText("Calc!B3, “row 3 mine”");
      await page.waitForTimeout(ms + 300);
      expect(JSON.stringify([await column(ws, "Calc", 1), await column(ws, "Calc", 2)])).not.toContain("mine");
      await expect(errors(page)).toHaveCount(0);
    });
  }

  for (const where of ["the cell", "the formula bar"]) test(`text typed for a record of a table goes to that record when rows move (${where}, ${ms} ms)`, async ({ page }) => {
    const { ws, line, cities } = await trips(page);
    const { view_id } = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
    await goToCell(page, "B3");
    await expect(bar(page)).toHaveValue("x");
    if (where === "the formula bar") { await bar(page).click(); await page.keyboard.press("End"); }
    else await page.keyboard.press("F2");
    await page.keyboard.type(" mine");
    await ws.call("insert_rows", { view_id, at: 0, count: 1 });
    // The page has read the rows again: another record is in this one.
    await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveAttribute("aria-label", /old$/);
    line.out = ms;
    await page.keyboard.press("Enter");
    await expect.poll(cities).toEqual([null, "old", "x mine"]);
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });

  test(`text typed for a record that is deleted meanwhile is kept in the note (${ms} ms)`, async ({ page }) => {
    const { ws, line, cities } = await trips(page);
    const { view_id } = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
    await page.keyboard.press("F2");
    await page.keyboard.type(" mine");
    await ws.call("delete_rows", { view_id, start: 0, count: 1 });
    await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveAttribute("aria-label", /x$/);
    line.out = ms;
    await page.keyboard.press("Enter");
    await expect(note(page)).toContainText("trips!B2, “old mine”");
    await page.waitForTimeout(ms + 300);
    expect(await cities()).toEqual(["x"]);
  });

  for (const others of [false, true]) test(`rows typed quickly under the last one are all added, in order (${others ? "somebody else adds one too, " : ""}${ms} ms)`, async ({ page }) => {
    const { ws, line, cities } = await trips(page);
    const { view_id } = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
    await goToCell(page, "B4");
    const go = gate(line, ["edit"], async () => { if (others) await ws.call("edit", { view_id, edits: [{ row: 2, column: "city", value: "theirs" }] }); });
    line.out = ms;
    for (const n of ["n1", "n2", "n3"]) { await page.keyboard.type(n); await page.keyboard.press("Enter"); }
    go();
    await expect.poll(cities, { timeout: 20_000 }).toEqual(["old", "x", ...(others ? ["theirs"] : []), "n1", "n2", "n3"]);
    await expect(errors(page)).toHaveCount(0);
    await expect(note(page)).toBeHidden();
  });

  test(`cells of one new row typed quickly are in one row (${ms} ms)`, async ({ page }) => {
    const { ws, line, cities } = await trips(page);
    const { view_id } = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
    await goToCell(page, "A4");
    const go = gate(line, ["edit"], async () => { await ws.call("edit", { view_id, edits: [{ row: 2, column: "city", value: "theirs" }] }); });
    line.out = ms;
    for (const [id, city] of [["7", "n1"], ["8", "n2"]]) {
      await page.keyboard.type(id); await page.keyboard.press("Tab");
      await page.keyboard.type(city); await page.keyboard.press("Enter");
    }
    go();
    await expect.poll(cities, { timeout: 20_000 }).toEqual(["old", "x", "theirs", "n1", "n2"]);
    const ids = await ws.call("fetch", { view_id, row_start: 0, row_count: 10, column_start: 0, column_count: 1 });
    expect(ids.rows.map((x) => x[0])).toEqual([1, 2, null, 7, 8]);
    await expect(errors(page)).toHaveCount(0);
  });

  test(`rows typed under one that is refused are kept in the note (${ms} ms)`, async ({ page }) => {
    const { line, cities } = await trips(page);
    await goToCell(page, "A4");
    const go = gate(line, ["edit"]);
    line.out = ms;
    for (const n of ["word", "8", "9"]) { await page.keyboard.type(n); await page.keyboard.press("Enter"); }
    go();
    await expect(note(page)).toContainText("trips!A5, “8”");
    await expect(note(page)).toContainText("the row typed above it was not saved");
    await page.waitForTimeout(ms + 300);
    expect(await cities()).toEqual(["old", "x"]);
  });

  test(`a paste right after a copy pastes what was copied (${ms} ms)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc");
    await put(ws, 0, 0, 0, "first");
    await put(ws, 0, 1, 0, "second");
    await expect(bar(page)).toHaveValue("first");
    await page.keyboard.press("ControlOrMeta+c");
    await expect(messages(page).filter({ hasText: "Copied 1 cell" })).toBeVisible();
    await page.keyboard.press("ArrowDown");
    await expect(at(page)).toHaveText("A2");
    const go = gate(line, ["area_read"]);
    line.out = ms;
    await page.keyboard.press("ControlOrMeta+c");
    await page.keyboard.press("ArrowDown");
    // What the clipboard still has.
    await paste(page, "first");
    go();
    await expect.poll(async () => (await column(ws, "Calc"))[2], { timeout: 15_000 }).toBe("second");
    await expect(errors(page)).toHaveCount(0);
  });
}

test("a paste right after the first copy of all waits for it, and a copy that fails pastes nothing", async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  await put(ws, 0, 0, 0, "first");
  await expect(bar(page)).toHaveValue("first");
  let go = gate(line, ["area_read"]);
  await page.keyboard.press("ControlOrMeta+c");
  await page.keyboard.press("ArrowDown");
  await paste(page, "");
  go();
  await expect.poll(async () => (await column(ws, "Calc"))[1]).toBe("first");
  go = gate(line, ["area_read"]);
  const before = line.before!;
  line.before = async (op, m) => { await before(op, m); if (op === "area_read") m.sheet = 99; };
  await page.keyboard.press("ControlOrMeta+c");
  await page.keyboard.press("ArrowDown");
  await paste(page, "first");
  go();
  await expect(page.getByRole("alert").filter({ hasText: "Nothing was pasted: the copy before it did not finish." })).toBeVisible();
  expect((await column(ws, "Calc"))[2]).toBeNull();
});

test("an edit that waits for the text of its cell does not open in another row", async ({ page }) => {
  const { ws, line } = await start(page, "Calc", "Other");
  for (let r = 0; r < 4; r++) await put(ws, 1, r, 0, `row ${r + 1}`);
  line.hold = "sheet_fetch";
  await tab(page, "Other").click();
  await page.keyboard.press("F2");
  await page.keyboard.type("mine");
  await expect(page.locator(".busy")).toHaveText("Loading the cell…");
  const read = line.done.sheets ?? 0;
  await ws.call("sheet_insert_rows", { sheet: 1, at: 0, count: 1, layout: (await ws.call("sheets"))[1].layout });
  await expect.poll(() => line.done.sheets ?? 0).toBeGreaterThan(read);
  line.release();
  await expect(errors(page).filter({ hasText: "“mine” was not entered" })).toContainText("Rows or columns were added, deleted or moved.");
  await page.waitForTimeout(300);
  expect(await column(ws, "Other")).toEqual([null, "row 1", "row 2", "row 3", "row 4", null]);
});

for (const key of ["Enter", "Tab"]) test(`a word and ${key} typed before the new sheet is there are its first entry`, async ({ page }) => {
  const { ws, line } = await start(page, "Calc");
  line.hold = "sheet_create";
  await menuCommand(page, "Insert", /^New sheet/);
  await page.keyboard.type("word");
  await page.keyboard.press(key);
  await expect(page.locator(".busy")).toHaveText("Adding the sheet…");
  line.release();
  await expect(names(page)).toHaveCount(2);
  await expect(at(page)).toHaveText(key === "Enter" ? "A2" : "B1");
  await expect.poll(async () => (await column(ws, (await open(page).textContent())!))[0]).toBe("word");
  expect((await column(ws, "Calc"))[0]).toBeNull();
  await expect(errors(page)).toHaveCount(0);
});

for (const ms of [0, 300]) {
  for (const [left, how] of [[true, "one entry"], [true, "three quick entries"], [true, "a fill"], [false, "one entry"]] as const) test(`a sheet is duplicated ${left ? "to the left" : "to the right"} while ${how} is on its way: nothing lands in another sheet (${ms} ms)`, async ({ page }) => {
    const { ws, line } = await start(page, "Calc", "Other", "Third");
    await put(ws, 1, 0, 1, "top");
    await tab(page, "Other").click();
    await goToCell(page, "B2");
    if (how === "a fill") { await page.keyboard.press("ArrowUp"); await expect(bar(page)).toHaveValue("top"); }
    const go = gate(line, ["sheet_set", "sheet_fill"], async () => { await ws.call("sheet_duplicate", { sheet: left ? 0 : 2 }); });
    line.out = ms;
    const typed = how === "one entry" ? ["one"] : how === "a fill" ? [] : ["one", "two", "three"];
    for (const t of typed) { await page.keyboard.type(t); await page.keyboard.press("Enter"); }
    if (how === "a fill") { await page.keyboard.press("Shift+ArrowDown"); await page.keyboard.press("Shift+ArrowDown"); await page.keyboard.press("ControlOrMeta+d"); }
    go();
    await expect(page.locator(".tab-name")).toHaveCount(4);
    if (how === "a fill") await expect(page.locator(".toast-error, .grid-note")).not.toHaveCount(0);
    else await expect.poll(() => column(ws, "Other", 1)).toEqual(["top", ...typed, null, null, null, null].slice(0, 6));
    await page.waitForTimeout(ms + 300);
    for (const s of (await ws.call("sheets")).filter((s) => s.name !== "Other")) expect(await column(ws, s.name, 1), s.name).toEqual([null, null, null, null, null, null]);
    if (how !== "a fill") { await expect(note(page)).toBeHidden(); await expect(errors(page)).toHaveCount(0); }
    else expect(await column(ws, "Other", 1)).toEqual(["top", null, null, null, null, null]);
  });
}

test("a version is restored while entries are on their way: they are kept in the note", async ({ page }) => {
  const { wb, ws, line } = await start(page, "Calc", "Other");
  await put(ws, 1, 0, 0, "kept");
  const post = (path: string, body: unknown) => page.evaluate(async ([path, body]) => {
    const r = await fetch(path as string, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    if (!r.ok) throw new Error(await r.text());
    return r.json();
  }, [path, body] as const);
  const { id } = await post(`/api/workbooks/${wb}/versions`, { name: "Before", note: "" });
  // The restore gives the sheets another order as well.
  await reorder(ws, 1, 0);
  await expect(page.locator(".tab-name")).toHaveText(["Other", "Calc"]);
  await tab(page, "Other").click();
  await goToCell(page, "A2");
  const go = gate(line, ["sheet_set"], async () => { await post(`/api/workbooks/${wb}/versions/${id}/restore`, {}); });
  await page.keyboard.type("one");
  await page.keyboard.press("Enter");
  go();
  await expect(note(page)).toContainText("Other!A2, “one”");
  await page.waitForTimeout(300);
  expect([await column(ws, "Calc"), await column(ws, "Other")]).toEqual([[null, null, null, null, null, null], ["kept", null, null, null, null, null]]);
});

for (const where of ["the cell", "the formula bar"]) test(`a cell that is emptied while its record is deleted elsewhere: that is said (${where})`, async ({ page }) => {
  const { ws, cities } = await trips(page);
  const { view_id } = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
  if (where === "the cell") await page.keyboard.press("F2"); else await bar(page).click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Backspace");
  await ws.call("delete_rows", { view_id, start: 0, count: 1 });
  await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveAttribute("aria-label", /x$/);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("alert").filter({ hasText: "Not saved: rows or columns were added, deleted or moved while you were typing." })).toBeVisible();
  expect(await cities()).toEqual(["x"]);
});
