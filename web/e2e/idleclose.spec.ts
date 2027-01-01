// #439: the server closes a workbook that was not used for a while, or to make room for another one. A
// change that the page sends at that moment is refused, or never answered. The page holds it for 90
// seconds (an hour on the person's own computer). So it has to come back by itself and send it again: the
// person may be away by then. With nothing held the workbook stays closed, or every forgotten tab would
// keep one open. An entry that is still open is no change yet: only the person ends it.
//
// That moment is short. So the test keeps the page's request from the server and ends the connection with
// the words of the server (state.rs, ws.rs). In one test the server closes the workbook itself.

import { expect, test, type Page, type WebSocketRoute } from "@playwright/test";
import { Server, goToCell, menuCommand } from "./server";

type Frame = { id: number; op: string; mutation_id?: string };

/** What the server tells the pages of a workbook that it closes for one of these reasons. */
const CLOSED = { event: "workbook_closed", reason: "idle" };

/** The requests of these tests that change the workbook. */
const CHANGES = ["sheet_set", "sheet_fill", "sheet_insert_rows", "edit"];

/** A page's connection to the server, in the hands of the test. */
class Line {
  /** How often the page connected, or tried to. */
  tries = 0;
  /** The server cannot be reached: connecting fails. */
  down = false;
  /** The changes that the page sent, also those that did not arrive. */
  sent: Frame[] = [];
  /** The request that was kept from the server. */
  caught: Frame | undefined;
  /** What the server itself said when it closed the workbook. */
  told: unknown;
  private wanted = "";
  private lost = 0;
  private page!: WebSocketRoute;
  private server!: WebSocketRoute;

  async tap(page: Page): Promise<void> {
    await page.routeWebSocket(/\/ws\//, (client) => {
      this.tries++;
      if (this.down) { void client.close(); return; }
      const server = client.connectToServer();
      [this.page, this.server] = [client, server];
      client.onMessage((m) => {
        const frame = JSON.parse(String(m)) as Frame;
        if (CHANGES.includes(frame.op)) this.sent.push(frame);
        if (frame.op === this.wanted) { this.wanted = ""; this.caught = frame; } else server.send(m);
      });
      server.onMessage((m) => {
        const said = JSON.parse(String(m)) as { id?: number; event?: string };
        if (said.event === CLOSED.event) this.told = said;
        if (said.id !== this.lost) client.send(m);
      });
    });
  }

  /** Keep the next request with this `op` from the server. */
  intercept(op: string): void { this.wanted = op; this.caught = undefined; }
  /** It arrives after all, */
  pass(): void { this.server.send(JSON.stringify(this.caught)); }
  /** or it arrives and is carried out, but the answer is lost on its way back. */
  deliver(): void { this.lost = this.caught!.id; this.pass(); }

  /** A closing workbook refuses what still comes in, */
  refuse(): void {
    this.say({ id: this.caught!.id, ok: false, error: "this workbook was closed on the server; reconnect to reopen it", code: "unavailable" });
  }
  /** its pages are told, */
  tell(): void { this.say(CLOSED); }
  /** and their connections end. */
  cut(): void { void this.page.close(); }
  private say(message: unknown): void { this.page.send(JSON.stringify(message)); }
}

/** What a page that sent a change too late can hear, in the order in which it hears it. */
const refusedThenTold = (line: Line) => { line.refuse(); line.tell(); line.cut(); };
const toldThenRefused = (line: Line) => { line.tell(); line.refuse(); line.cut(); };
const neverAnswered = (line: Line) => { line.tell(); line.cut(); };

const status = (page: Page) => page.locator(".status-text");
const panel = (page: Page) => page.locator(".workbook-failure").first();
/** The mark of an open connection. It is not drawn beside "Not saved" and "Paused". */
const connected = (page: Page) => page.locator(".status-dot.status-open");
/** The cell that is being typed in, */
const editor = (page: Page) => page.getByRole("combobox", { name: "Edit cell" });
/** and why it was not saved. */
const reason = (page: Page) => page.locator(".formula-problem");

/** What the page showed: its status, the text of the panel, and the text of the cell that is typed in. */
type Shown = { status: string; panel: string | null; draft: string | null };

/** Note what the page shows, after every step that changed it. */
async function listen(page: Page): Promise<void> {
  await page.addInitScript(() => {
    try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ }
    const all: Shown[] = (window as unknown as { shown: Shown[] }).shown = [];
    // Read when the page has done its step: what stands there only during one is never seen.
    const step = new MessageChannel();
    step.port1.onmessage = () => {
      const panel = document.querySelector<HTMLElement>(".workbook-failure"), cell = document.querySelector<HTMLTextAreaElement>(".grid-editor");
      const now: Shown = {
        status: document.querySelector(".status-text")?.textContent ?? "",
        panel: panel && !panel.hidden ? panel.innerText : null,
        draft: cell && getComputedStyle(cell).display !== "none" ? cell.value : null,
      };
      if (JSON.stringify(all.at(-1)) !== JSON.stringify(now)) all.push(now);
    };
    new MutationObserver(() => step.port2.postMessage(0))
      .observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
  });
}

const shown = (page: Page) => page.evaluate(() => (window as unknown as { shown: Shown[] }).shown);

/** While a change was not saved the panel never said that everything is. Where it said that the workbook
 *  is paused, it also said, in the words of the status, that something is not saved yet. */
async function honest(page: Page): Promise<void> {
  for (const { status, panel, draft } of await shown(page)) {
    if (panel === null) continue;
    const waits = /^Not saved yet/.test(status) || draft !== null;
    if (/^Not saved/.test(status) || waits) expect(panel, `the panel, while the status said "${status}"`).not.toContain("Everything is saved");
    if (waits && panel.includes("This workbook is paused")) expect(panel).toMatch(/not saved yet/i);
  }
}

/** From then on the status never said "Saved", or only with the entry open again in its cell. */
async function neverCalledSaved(page: Page, since: number): Promise<void> {
  const said = (await shown(page)).slice(since);
  expect(said.filter((x) => x.status === "Saved" && x.draft === null), 'the page said "Saved"').toEqual([]);
}

async function ready(page: Page): Promise<void> {
  await expect(connected(page)).toBeVisible();
  await expect(page.getByRole("grid", { name: /^Sheet / })).toHaveAttribute("aria-colcount", /\d+/);
}

type Call = [op: string, params: Record<string, unknown>];
const inA1 = (value: string): Call => ["sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value }] }];

/** A page on a new workbook with one empty sheet, or with what `first` puts there. */
async function open(page: Page, server: Server, name: string, first?: Call): Promise<{ wb: string; line: Line }> {
  const wb = await server.createWorkbook(name), ws = await server.connect(wb), line = new Line();
  await ws.call("sheet_create", { name: "Sheet1" });
  if (first) await ws.call(...first);
  ws.close();
  await listen(page);
  await line.tap(page);
  await page.goto(`${server.url}/w/${wb}`);
  await ready(page);
  return { wb, line };
}

/** Go to a cell of column A, and wait until the page has read it: what is entered over a cell that was not
 *  read yet is not checked against what others did. Only for a page that is connected: a paused one reads
 *  nothing more. */
async function goTo(page: Page, row: number): Promise<void> {
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < row; i++) await page.keyboard.press("ArrowDown");
  await expect(page.locator("[role=gridcell][aria-selected=true]")).toHaveAttribute("aria-label", new RegExp(`^A${row + 1}: (?!loading)`));
}

async function enter(page: Page, row: number, text: string): Promise<void> {
  await goTo(page, row);
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
}

/** Enter `text` in A1. What the page sends for it first does not reach the server. */
async function enterLate(page: Page, line: Line, text = "41", op = "sheet_set"): Promise<void> {
  line.intercept(op);
  await enter(page, 0, text);
  await expect.poll(() => line.caught?.op).toBe(op);
}

/** A1 and A2 as they are stored. */
async function stored(server: Server, wb: string): Promise<(string | null)[]> {
  const ws = await server.connect(wb);
  try {
    const { rows } = await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 2, column_count: 1 });
    return [0, 1].map((r) => rows[r]?.[0]?.[0] ?? null);
  } finally { ws.close(); }
}

/** The page changed the workbook once, under the id that the change was sent with first. */
async function madeOnce(page: Page, server: Server, wb: string, line: Line): Promise<void> {
  const ws = await server.connect(wb), history = await ws.call<Frame[]>("history");
  ws.close();
  // What a test does without the page has no id.
  expect(history.flatMap((x) => x.mutation_id ?? [])).toEqual([line.sent[0].mutation_id]);
  await honest(page);
}

async function storedOnce(page: Page, server: Server, wb: string, line: Line, a1 = "41"): Promise<void> {
  await expect.poll(() => stored(server, wb), { timeout: 20_000 }).toEqual([a1, null]);
  await madeOnce(page, server, wb, line);
}

/** Without a key press the page came back and saved the change. */
async function savedOnce(page: Page, server: Server, wb: string, line: Line, a1?: string): Promise<void> {
  // Long before it would be given up.
  await expect(status(page)).toHaveText("Saved", { timeout: 20_000 });
  await storedOnce(page, server, wb, line, a1);
}

/** The page is as it was: nothing lies over the cells, the tools answer, and the next entry is saved. */
async function asBefore(page: Page, server: Server, wb: string, a1 = "41"): Promise<void> {
  await expect(panel(page)).toBeHidden();
  await expect(page.getByRole("toolbar", { name: "Workbook tools" })).not.toHaveAttribute("inert");
  await enter(page, 1, "5");
  await expect.poll(() => stored(server, wb)).toEqual([a1, "5"]);
  await expect(status(page)).toHaveText("Saved");
}

/** A1 is there when the page is loaded anew. */
async function thereAfterReload(page: Page): Promise<void> {
  await page.reload();
  await ready(page);
  await goTo(page, 0);
  await expect(page.locator(".formula-input")).toHaveValue("41");
}

/** Stop the page's clock. From here on its time passes only as the test says, however slow the machine is. */
async function stopClock(page: Page): Promise<void> {
  // It can only be stopped at a time that is still to come.
  await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 60_000);
}

/** The person goes on, with a key where the page waits for one. */
async function goOn(page: Page): Promise<void> {
  await expect.poll(async () => await connected(page).count() > 0 || await panel(page).isVisible()).toBe(true);
  if (!await connected(page).count()) await page.keyboard.press("ArrowDown");
  await expect(connected(page)).toHaveCount(1, { timeout: 20_000 });
}

/** The person presses the button of the panel. */
async function openAgain(page: Page): Promise<void> {
  await panel(page).getByRole("button", { name: "Open again" }).click();
  await expect(connected(page)).toHaveCount(1, { timeout: 20_000 });
}

/** Start or stop a workbook, and wait until it is. */
const run = (server: Server, wb: string, action: "start" | "stop") =>
  server.api(`/api/workbooks/${wb}/runtime`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ action }) });

test.describe("a change that meets the closing", () => {
  const server = new Server();
  test.beforeAll(async () => server.start());
  test.afterAll(async () => server.dispose());

  for (const [way, close] of [
    ["refused, and then the page is told", refusedThenTold],
    ["the page is told, and then it is refused", toldThenRefused],
    ["the page is told, and it is never answered", neverAnswered],
  ] as const) {
    test(`is saved without a key press: ${way}`, async ({ page }) => {
      const { wb, line } = await open(page, server, "Too late");
      await enterLate(page, line);
      close(line);
      await savedOnce(page, server, wb, line);
      await asBefore(page, server, wb);
      await thereAfterReload(page);
    });
  }

  test("is not made twice where the server did make it", async ({ page }) => {
    const { wb, line } = await open(page, server, "Only once");
    await enterLate(page, line);
    // Today's server answers a change before it closes the workbook. An answer can still be lost on its way.
    line.deliver();
    await expect.poll(() => stored(server, wb)).toEqual(["41", null]);
    neverAnswered(line);
    await savedOnce(page, server, wb, line);
  });

  const cells = (wb: string): Promise<unknown> => stored(server, wb);
  for (const { what, op, first, make, read, made } of [
    { what: "a fill", op: "sheet_fill", first: inA1("41"), read: cells, made: ["41", "41"],
      make: async (page: Page) => { await goTo(page, 1); await page.keyboard.press("ControlOrMeta+d"); } },
    { what: "an inserted row", op: "sheet_insert_rows", first: inA1("41"), read: cells, made: [null, "41"],
      make: async (page: Page) => { await goTo(page, 0); await menuCommand(page, "Insert", /[Rr]ow.* above/); } },
    { what: "a new record of a Table", op: "edit",
      first: ["create_table_from_query", { name: "trips", sql: "SELECT * FROM (VALUES (1, 'old'), (2, 'x')) v(id, city)" }] as Call,
      read: (wb: string) => server.exportCsv(wb, { table: "trips" }), made: "id,city\n1,old\n2,x\n,new\n",
      make: async (page: Page) => {
        await page.getByRole("tab", { name: "trips", exact: true }).click();
        await expect(page.locator(".formula-input")).toHaveValue("1");
        await goToCell(page, "B4");
        await page.keyboard.type("new");
        await page.keyboard.press("Enter");
      } },
  ]) test(`is made once too when it is ${what}`, async ({ page }) => {
    const { wb, line } = await open(page, server, "Whatever it is", first);
    line.intercept(op);
    await make(page);
    await expect.poll(() => line.caught?.op).toBe(op);
    refusedThenTold(line);
    // The second try is carried out, and its answer is lost: the third one must not do it again.
    line.intercept(op);
    await expect.poll(() => line.caught?.op, "it is sent again").toBe(op);
    line.deliver();
    await expect.poll(() => read(wb)).toEqual(made);
    line.cut();
    await expect(status(page)).toHaveText("Saved", { timeout: 20_000 });
    expect(await read(wb)).toEqual(made);
    expect(line.sent).toHaveLength(3);
    await madeOnce(page, server, wb, line);
  });

  test("brings the page back over one new connection, not two", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "One line");
    await enterLate(page, line);
    refusedThenTold(line);
    await savedOnce(page, server, wb, line);
    // The end of the pause and the usual try after a lost connection: one of them connects.
    await page.clock.fastForward(10_000);
    await asBefore(page, server, wb);
    expect(line.tries).toBe(2);
  });

  test("is saved too when it is made after the page was told", async ({ page }) => {
    const { wb, line } = await open(page, server, "Just after");
    await goTo(page, 0);
    // The panel tells how large the workbook is. Until it knows that, the cells can be typed in.
    let answer = () => {};
    const answered = new Promise<void>((ok) => { answer = ok; });
    await page.route(/\/api\/workbooks\/[^/]+\/runtime$/, async (route) => {
      if (route.request().method() === "GET") await answered;
      await route.continue();
    });
    line.tell();
    line.cut();
    await expect(status(page)).toHaveText("Paused");
    await page.keyboard.type("41");
    await page.keyboard.press("Enter");
    await expect(status(page)).not.toHaveText("Paused");
    answer();
    await savedOnce(page, server, wb, line);
  });

  /** `formula` is entered over 40. Before the page sends it, it asks whether it can be read. The question
   *  meets the closing, and is asked again before anything is stored. It waits for its answer now. */
  async function askedAgain(page: Page, formula: string, close: (line: Line) => void): Promise<{ wb: string; line: Line; since: number }> {
    const { wb, line } = await open(page, server, "Formula", inA1("40"));
    await enterLate(page, line, formula, "sheet_check_formula");
    const since = (await shown(page)).length;
    close(line);
    line.intercept("sheet_check_formula");
    await expect.poll(() => line.caught?.op, { message: "the page asks again", timeout: 20_000 }).toBe("sheet_check_formula");
    expect(line.sent, "what was sent without an answer").toEqual([]);
    expect(await stored(server, wb)).toEqual(["40", null]);
    await neverCalledSaved(page, since);
    return { wb, line, since };
  }

  test("is saved too when it is a formula that was still being checked", async ({ page }) => {
    const { wb, line } = await askedAgain(page, "=40+2", neverAnswered);
    line.pass();
    await savedOnce(page, server, wb, line, "42");
    await asBefore(page, server, wb, "42");
  });

  test("replaces nothing when it is a formula that cannot be read: the person gets it back, with the reason", async ({ page }) => {
    const { wb, line, since } = await askedAgain(page, "=40+", refusedThenTold);
    line.pass();
    await expect(editor(page)).toHaveValue("=40+");
    await expect(reason(page)).toContainText("a value is missing");
    expect(line.sent).toEqual([]);
    expect(await stored(server, wb)).toEqual(["40", null]);
    await neverCalledSaved(page, since);
    await editor(page).fill("=40+2");
    await editor(page).press("Enter");
    await savedOnce(page, server, wb, line, "42");
  });

  test("is given back when it is a formula that could not be checked in that time", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Never checked", inA1("40"));
    await enterLate(page, line, "=40+2", "sheet_check_formula");
    await stopClock(page);
    const since = (await shown(page)).length;
    line.down = true;
    neverAnswered(line);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    await page.clock.runFor(91_000);
    await expect(editor(page)).toHaveValue("=40+2");
    await expect(reason(page)).toContainText("Formula not saved");
    line.down = false;
    await page.clock.resume();
    await expect(connected(page)).toHaveCount(1, { timeout: 20_000 });
    // It is not sent by itself any more.
    await expect(editor(page)).toHaveValue("=40+2");
    expect(line.sent).toEqual([]);
    await neverCalledSaved(page, since);
    await editor(page).press("Enter");
    await savedOnce(page, server, wb, line, "42");
  });

  test("does not replace what another person entered meanwhile", async ({ page }) => {
    const { wb, line } = await open(page, server, "Two people");
    await enterLate(page, line);
    line.down = true;
    refusedThenTold(line);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    const other = await server.connect(wb);
    await other.call(...inA1("theirs"));
    other.close();
    line.down = false;
    // It is sent, refused, and the person here decides.
    const toast = page.locator(".toast-error").filter({ hasText: "someone else changed A1" });
    await expect(toast.getByRole("button", { name: "Overwrite" })).toBeVisible({ timeout: 20_000 });
    expect(await stored(server, wb)).toEqual(["theirs", null]);
    await honest(page);
  });

  test("is called not saved while the page cannot connect, and is given up after 90 seconds", async ({ page }) => {
    await page.clock.install();
    const { line } = await open(page, server, "No way back");
    await enterLate(page, line);
    await stopClock(page);
    line.down = true;
    refusedThenTold(line);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    await page.clock.runFor(5_000);
    // By now the page tried to connect, or it shows its panel. A person goes by what that says.
    await expect.poll(async () => line.tries > 1 || await panel(page).isVisible()).toBe(true);
    await honest(page);
    await expect.poll(() => line.tries, "the page tries to connect").toBeGreaterThan(1);
    // 89 seconds after it was refused: a full server can need more than a minute until it has room again.
    await page.clock.runFor(84_000);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    // And 91.
    await page.clock.runFor(2_000);
    await expect(status(page)).toHaveText("Not saved");
    await honest(page);
  });

  test("is held for 30 seconds only when the connection is lost for another reason", async ({ page }) => {
    // Others can go on with the workbook then, and not every change is checked against what they did.
    await page.clock.install();
    const { line } = await open(page, server, "Another reason");
    // Also in a page that came back from such a closing before.
    await enterLate(page, line, "7");
    refusedThenTold(line);
    await expect(status(page)).toHaveText("Saved", { timeout: 20_000 });
    await enterLate(page, line);
    await stopClock(page);
    line.down = true;
    line.cut();
    await expect(status(page)).toHaveText(/^Not saved yet/);
    await page.clock.runFor(29_000);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    await page.clock.runFor(2_000);
    await expect(status(page)).toHaveText("Not saved");
  });

  for (const [when, pass] of [
    ["it was given up", (page: Page) => page.clock.runFor(91_000)],
    // The time went on, and the timers of the page did not.
    ["the computer slept for longer than that", async (page: Page) => page.clock.setSystemTime(await page.evaluate(() => Date.now()) + 10 * 60_000)],
  ] as const) test(`is not sent any more after ${when}`, async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Given up");
    await enterLate(page, line);
    await stopClock(page);
    line.down = true;
    refusedThenTold(line);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    await pass(page);
    line.down = false;
    await page.clock.resume();
    await goOn(page);
    await expect(status(page)).toHaveText("Not saved");
    await enter(page, 1, "5");
    // "Saved" comes back with the answer to the second entry, and only when no other change is held.
    await expect(status(page)).toHaveText("Saved");
    expect(line.sent).toHaveLength(2);
    expect(await stored(server, wb)).toEqual([null, "5"]);
  });

  test("is still said to be lost when the workbook is closed again after it was given up", async ({ page }) => {
    await page.clock.install();
    const { line } = await open(page, server, "Given up, then paused");
    await enterLate(page, line);
    await stopClock(page);
    line.down = true;
    refusedThenTold(line);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    await page.clock.runFor(91_000);
    await expect(status(page)).toHaveText("Not saved");
    line.down = false;
    await page.clock.resume();
    await goOn(page);
    line.tell();
    line.cut();
    await expect(panel(page)).toContainText("This workbook is paused");
    await expect(panel(page)).toContainText("A change was lost");
    await expect(status(page)).toHaveText("Not saved");
    await honest(page);
  });

  test("is a reason to come back, and nothing else is: a page with nothing to save waits for the person", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Nothing held");
    await enter(page, 0, "41");
    await expect.poll(() => line.sent.length).toBe(1);
    await expect(status(page)).toHaveText("Saved");
    await stopClock(page);
    line.tell();
    line.cut();
    await expect(panel(page)).toContainText("Everything is saved");
    await expect(status(page)).toHaveText("Paused");
    await page.clock.fastForward(10 * 60_000);
    await expect(panel(page)).toContainText("This workbook is paused");
    expect(line.tries).toBe(1);
    await page.clock.resume();
    await goOn(page);
    await expect(panel(page)).toBeHidden();
    expect(await stored(server, wb)).toEqual(["41", null]);
  });

  test("is a reason to come back, and a question on its way is none", async ({ page }) => {
    await page.clock.install();
    const { line } = await open(page, server, "Only a question");
    // Whether the sheets are protected: the command asks that before it offers anything.
    line.intercept("workbook_structure");
    await menuCommand(page, "Sheet", /^Protect workbook/);
    await expect.poll(() => line.caught?.op).toBe("workbook_structure");
    await stopClock(page);
    refusedThenTold(line);
    await expect(panel(page)).toContainText("Everything is saved");
    await expect(status(page)).toHaveText("Paused");
    await page.clock.fastForward(10 * 60_000);
    await expect(panel(page)).toContainText("Everything is saved");
    expect(line.tries).toBe(1);
  });
});

test.describe("an entry that is still open at the closing", () => {
  const server = new Server();
  test.beforeAll(async () => server.start());
  test.afterAll(async () => server.dispose());

  test("stays open while the person types, and the page comes back by itself", async ({ page }) => {
    const { wb, line } = await open(page, server, "Still typing");
    await goTo(page, 0);
    await page.keyboard.type("4");
    await expect(editor(page)).toHaveValue("4");
    line.tell();
    line.cut();
    await expect.poll(() => line.tries, { message: "the page connects again by itself", timeout: 20_000 }).toBeGreaterThan(1);
    await expect(connected(page)).toHaveCount(1);
    await expect(editor(page)).toBeFocused();
    await expect(editor(page)).toHaveValue("4");
    await page.keyboard.type("1");
    await page.keyboard.press("Enter");
    // Once: "4" was never a change of its own.
    await savedOnce(page, server, wb, line);
    await asBefore(page, server, wb);
  });

  /** Nobody types for two minutes, and then the workbook is closed. The page says what is not saved. */
  async function closedLater(page: Page, line: Line): Promise<void> {
    await page.clock.fastForward(2 * 60_000);
    line.tell();
    line.cut();
    await expect(panel(page)).toBeVisible();
    await expect(panel(page)).toContainText("This workbook is paused");
    await expect(panel(page)).toContainText("not saved yet");
  }

  for (const [what, first, rest, result, bar] of [
    ["a value", "4", "1", "41", false],
    ["a formula", "=40+", "2", "42", false],
    ["a formula in the formula bar", "=40+", "2", "42", true],
  ] as const) test(`stays as it is under the panel, and is not stored, when it was left open: ${what}`, async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Left open", inA1("40")), field = bar ? page.locator(".formula-input") : editor(page);
    await goTo(page, 0);
    if (bar) await field.fill(first); else await page.keyboard.type(first);
    await expect(field).toHaveValue(first);
    await closedLater(page, line);
    // Nothing is sent for it. So it is no reason to come back either.
    await page.clock.fastForward(10 * 60_000);
    await expect(panel(page)).toContainText("not saved yet");
    expect(line.tries).toBe(1);
    await openAgain(page);
    await expect(field).toBeFocused();
    await expect(field).toHaveValue(first);
    expect(line.sent).toEqual([]);
    expect(await stored(server, wb)).toEqual(["40", null]);
    // The person goes on where the entry was left.
    await page.keyboard.type(rest);
    await page.keyboard.press("Enter");
    await savedOnce(page, server, wb, line, result);
  });

  /** "=40+" is entered over 40 and refused. It is still open, with the reason, when the workbook is closed. */
  async function refusedBefore(page: Page): Promise<{ wb: string; line: Line; why: string; since: number }> {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Refused before", inA1("40"));
    await enter(page, 0, "=40+");
    await expect(reason(page)).toContainText("a value is missing");
    const why = await reason(page).innerText(), since = (await shown(page)).length;
    await closedLater(page, line);
    expect(line.tries).toBe(1);
    await expect(editor(page)).toHaveValue("=40+");
    return { wb, line, why, since };
  }

  for (const [what, press] of [
    ["Enter", (page: Page) => editor(page).press("Enter")],
    ["Open again", openAgain],
  ] as const) test(`replaces nothing when it was refused before, and is there with its reason after ${what}`, async ({ page }) => {
    const { wb, line, why, since } = await refusedBefore(page);
    await press(page);
    await expect(connected(page)).toHaveCount(1, { timeout: 20_000 });
    await expect(editor(page)).toHaveValue("=40+");
    await expect(reason(page)).toHaveText(why);
    expect(line.sent).toEqual([]);
    expect(await stored(server, wb)).toEqual(["40", null]);
    await neverCalledSaved(page, since);
    await editor(page).fill("=40+2");
    await editor(page).press("Enter");
    await savedOnce(page, server, wb, line, "42");
  });

  test("is saved when it was refused before and the person corrects it under the panel", async ({ page }) => {
    const { wb, line } = await refusedBefore(page);
    await editor(page).fill("=40+2");
    await editor(page).press("Enter");
    await savedOnce(page, server, wb, line, "42");
    await asBefore(page, server, wb, "42");
  });
});

test.describe("on the person's own computer", () => {
  const server = new Server([], {}, false);
  test.beforeAll(async () => server.start());
  test.afterAll(async () => server.dispose());

  test("a change that meets the closing is held for an hour, and saved once the page can connect", async ({ page }) => {
    const line = new Line();
    await page.clock.install();
    await listen(page);
    await line.tap(page);
    await page.goto(server.launchUrl());
    await page.locator(".hm-tile", { hasText: "Blank workbook" }).click();
    await ready(page);
    // Opened like any other workbook, not as one that was made just now.
    await expect(status(page)).toHaveText("Saved");
    await page.reload();
    await ready(page);
    await enterLate(page, line);
    await stopClock(page);
    line.down = true;
    refusedThenTold(line);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    // Longer than on a team server, and then nearly the hour.
    await page.clock.runFor(91_000);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    await page.clock.fastForward(58 * 60_000);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    line.down = false;
    await page.clock.resume();
    await expect(status(page)).toHaveText("Saved", { timeout: 20_000 });
    await honest(page);
    await thereAfterReload(page);
  });
});

test.describe("a server with room for one workbook", () => {
  const server = new Server(["--memory-budget", "256MiB", "--min-workbook-memory", "256MiB", "--make-room-after", "0"]);
  test.beforeAll(async () => server.start());
  test.afterAll(async () => server.dispose());

  test("a change on its way when the workbook makes room for another one is saved when there is room again", async ({ page }) => {
    const other = await server.createWorkbook("Other");
    await run(server, other, "stop");
    await page.clock.install();
    const { wb, line } = await open(page, server, "Makes room");
    await enterLate(page, line);
    // What the server needs for the other workbook is not taken from the time that the change is held.
    await stopClock(page);
    await run(server, other, "start");
    // The words that the other tests use are those of the server.
    await expect.poll(() => line.told).toEqual(CLOSED);
    await run(server, other, "stop");
    await page.clock.resume();
    // The page can have been faster than the other workbook. Then it saved the change, and was closed again.
    await storedOnce(page, server, wb, line);

    // Closed with nothing held, it stays closed.
    await expect(status(page)).toHaveText(/^(Saved|Paused)$/);
    const { tries } = line;
    await run(server, other, "start");
    await expect(panel(page)).toContainText("Everything is saved");
    expect(line.tries).toBe(tries);
    expect((await server.api(`/api/workbooks/${wb}/runtime`)).allocation.state).toBe("stopped");
    await run(server, other, "stop");
    await thereAfterReload(page);
  });
});

test.describe("a server with room for one workbook, which closes one that is open after 30 seconds without use", () => {
  const server = new Server(["--memory-budget", "256MiB", "--min-workbook-memory", "256MiB"]);
  test.beforeAll(async () => server.start());
  test.afterAll(async () => server.dispose());

  test("a change is held until there is room again", async ({ page }) => {
    const other = await server.createWorkbook("Other");
    await run(server, other, "stop");
    const { wb, line } = await open(page, server, "Waits for room");
    await enterLate(page, line);
    line.down = true;
    refusedThenTold(line);
    const closed = Date.now();
    // Its place is taken by a workbook that somebody else has open.
    const them = await server.connect(other);
    line.down = false;
    await expect(status(page)).toHaveText("Saved", { timeout: 60_000 });
    expect(Date.now() - closed, "how long the server needed").toBeGreaterThan(30_000);
    await storedOnce(page, server, wb, line);
    them.close();
  });
});
