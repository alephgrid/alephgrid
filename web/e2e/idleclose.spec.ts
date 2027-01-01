// #439: the server closes a workbook that was not used for a while, or to make room for another one. A
// change that the page sends at that moment is refused, or never answered. The page holds it for 30
// seconds (an hour on the person's own computer). So it has to come back by itself and send it again: the
// person may be away by then. With nothing held the workbook stays closed, or every forgotten tab would
// keep one open.
//
// That moment is short. So the test keeps the page's request from the server and ends the connection with
// the words of the server (state.rs, ws.rs). In one test the server closes the workbook itself.

import { expect, test, type Page, type WebSocketRoute } from "@playwright/test";
import { Server } from "./server";

type Frame = { id: number; op: string; mutation_id?: string };

/** What the server tells the pages of a workbook that it closes for one of these reasons. */
const CLOSED = { event: "workbook_closed", reason: "idle" };

/** A page's connection to the server, in the hands of the test. */
class Line {
  /** How often the page connected, or tried to. */
  tries = 0;
  /** The server cannot be reached: connecting fails. */
  down = false;
  /** The changes of cells that the page sent, also those that did not arrive. */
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
        if (frame.op === "sheet_set") this.sent.push(frame);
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
  /** It arrives after all and is carried out, but the answer is lost on its way back. */
  deliver(): void { this.lost = this.caught!.id; this.server.send(JSON.stringify(this.caught)); }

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

/** Note what the panel says, each time with what the status says. */
async function listen(page: Page): Promise<void> {
  await page.addInitScript(() => {
    try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ }
    const heard: [string, string][] = (window as unknown as { heard: [string, string][] }).heard = [];
    // Read when the page has done its step: what stands there only during one is never seen.
    const step = new MessageChannel();
    step.port1.onmessage = () => {
      const panel = document.querySelector<HTMLElement>(".workbook-failure");
      if (!panel || panel.hidden) return;
      const now: [string, string] = [document.querySelector(".status-text")?.textContent ?? "", panel.innerText];
      if (String(heard.at(-1)) !== String(now)) heard.push(now);
    };
    new MutationObserver(() => step.port2.postMessage(0))
      .observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
  });
}

/** While a change was not saved the panel never said that everything is. Where it said that the workbook
 *  is paused, it also said, in the words of the status, that something is not saved yet. */
async function honest(page: Page): Promise<void> {
  for (const [status, text] of await page.evaluate(() => (window as unknown as { heard: [string, string][] }).heard)) {
    if (/^Not saved/.test(status)) expect(text, `the panel, while the status said "${status}"`).not.toContain("Everything is saved");
    if (/^Not saved yet/.test(status) && text.includes("This workbook is paused")) expect(text).toMatch(/not saved yet/i);
  }
}

async function ready(page: Page): Promise<void> {
  await expect(connected(page)).toBeVisible();
  await expect(page.getByRole("grid", { name: /^Sheet / })).toHaveAttribute("aria-colcount", /\d+/);
}

/** A page on a new workbook with one empty sheet. */
async function open(page: Page, server: Server, name: string): Promise<{ wb: string; line: Line }> {
  const wb = await server.createWorkbook(name), ws = await server.connect(wb), line = new Line();
  await ws.call("sheet_create", { name: "Sheet1" });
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

/** "41" is stored in A1: once, under the id that the change was sent with first. */
async function storedOnce(page: Page, server: Server, wb: string, line: Line): Promise<void> {
  await expect.poll(() => stored(server, wb), { timeout: 20_000 }).toEqual(["41", null]);
  const ws = await server.connect(wb), history = await ws.call<Frame[]>("history");
  ws.close();
  expect(history.filter((x) => x.op === "sheet_set").map((x) => x.mutation_id)).toEqual([line.sent[0].mutation_id]);
  await honest(page);
}

/** Without a key press the page came back and saved the change. */
async function savedOnce(page: Page, server: Server, wb: string, line: Line): Promise<void> {
  // Before the 30 seconds are over.
  await expect(status(page)).toHaveText("Saved", { timeout: 20_000 });
  await storedOnce(page, server, wb, line);
}

/** The page is as it was: nothing lies over the cells, the tools answer, and the next entry is saved. */
async function asBefore(page: Page, server: Server, wb: string): Promise<void> {
  await expect(panel(page)).toBeHidden();
  await expect(page.getByRole("toolbar", { name: "Workbook tools" })).not.toHaveAttribute("inert");
  await enter(page, 1, "5");
  await expect.poll(() => stored(server, wb)).toEqual(["41", "5"]);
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

  test("is saved too when the panel ends the entry", async ({ page }) => {
    const { wb, line } = await open(page, server, "Still typing"), cell = page.getByRole("combobox", { name: "Edit cell" });
    await goTo(page, 0);
    await page.keyboard.type("41");
    await expect(cell).toHaveValue("41");
    line.tell();
    line.cut();
    // The panel takes the keyboard, and with that the entry is over: nobody pressed Enter.
    await expect.poll(() => line.tries, { message: "the page connects again by itself", timeout: 20_000 }).toBeGreaterThan(1);
    await expect(connected(page)).toHaveCount(1);
    // A page that comes back and leaves the entry open is right too.
    if (await cell.isVisible()) await page.keyboard.press("Enter");
    await savedOnce(page, server, wb, line);
    await asBefore(page, server, wb);
  });

  test("is saved too when it was typed long before and left open", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Left open"), cell = page.getByRole("combobox", { name: "Edit cell" });
    await goTo(page, 0);
    await page.keyboard.type("41");
    await expect(cell).toHaveValue("41");
    // Who typed just now goes on typing. After two minutes nobody does, and the page ends the entry.
    await page.clock.fastForward(2 * 60_000);
    line.tell();
    line.cut();
    await savedOnce(page, server, wb, line);
    await expect(cell).toBeHidden();
    await asBefore(page, server, wb);
  });

  test("is called not saved when it cannot be sent: a formula that was refused and is still open", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Refused before"), cell = page.getByRole("combobox", { name: "Edit cell" });
    await enter(page, 0, "=40+");
    await expect(page.locator(".formula-problem")).toBeVisible();
    await page.clock.fastForward(2 * 60_000);
    line.tell();
    line.cut();
    await expect(panel(page)).toContainText("This workbook is paused");
    await expect(panel(page)).toContainText("not saved yet");
    expect(line.tries).toBe(1);
    // It is still there, and the person corrects it.
    await expect(cell).toHaveValue("=40+");
    await cell.fill("=40+1");
    await cell.press("Enter");
    await savedOnce(page, server, wb, line);
    await asBefore(page, server, wb);
  });

  test("is saved too when it is a formula that was still being checked", async ({ page }) => {
    const { wb, line } = await open(page, server, "Formula");
    // Before the page sends a formula it asks whether it can be read. This time the question meets the closing.
    await enterLate(page, line, "=40+1", "sheet_check_formula");
    refusedThenTold(line);
    await storedOnce(page, server, wb, line);
    await expect(status(page)).toHaveText("Saved");
  });

  test("does not replace what another person entered meanwhile", async ({ page }) => {
    const { wb, line } = await open(page, server, "Two people");
    await enterLate(page, line);
    line.down = true;
    refusedThenTold(line);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    const other = await server.connect(wb);
    await other.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "theirs" }] });
    other.close();
    line.down = false;
    // It is sent, refused, and the person here decides.
    const toast = page.locator(".toast-error").filter({ hasText: "someone else changed A1" });
    await expect(toast.getByRole("button", { name: "Overwrite" })).toBeVisible({ timeout: 20_000 });
    expect(await stored(server, wb)).toEqual(["theirs", null]);
    await honest(page);
  });

  test("is called not saved while the page cannot connect, and is given up after 30 seconds", async ({ page }) => {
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
    // 29 seconds after it was refused,
    await page.clock.runFor(24_000);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    // and 31.
    await page.clock.runFor(2_000);
    await expect(status(page)).toHaveText("Not saved");
    await honest(page);
  });

  test("is not sent any more after it was given up", async ({ page }) => {
    // Others may have gone on from there by then, and not every change is checked against what they did.
    await page.clock.install();
    const { wb, line } = await open(page, server, "Given up");
    await enterLate(page, line);
    await stopClock(page);
    line.down = true;
    refusedThenTold(line);
    await expect(status(page)).toHaveText(/^Not saved yet/);
    await page.clock.runFor(31_000);
    await expect(status(page)).toHaveText("Not saved");
    line.down = false;
    await page.clock.resume();
    await goOn(page);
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
    await page.clock.runFor(31_000);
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
    await page.clock.runFor(31_000);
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

  /** Start or stop a workbook, and wait until it is. */
  const run = (wb: string, action: "start" | "stop") =>
    server.api(`/api/workbooks/${wb}/runtime`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ action }) });

  test("a change on its way when the workbook makes room for another one is saved when there is room again", async ({ page }) => {
    const other = await server.createWorkbook("Other");
    await run(other, "stop");
    await page.clock.install();
    const { wb, line } = await open(page, server, "Makes room");
    await enterLate(page, line);
    // What the server needs for the other workbook is not taken from the 30 seconds.
    await stopClock(page);
    await run(other, "start");
    // The words that the other tests use are those of the server.
    await expect.poll(() => line.told).toEqual(CLOSED);
    await run(other, "stop");
    await page.clock.resume();
    // The page can have been faster than the other workbook. Then it saved the change, and was closed again.
    await storedOnce(page, server, wb, line);

    // Closed with nothing held, it stays closed.
    await expect(status(page)).toHaveText(/^(Saved|Paused)$/);
    const { tries } = line;
    await run(other, "start");
    await expect(panel(page)).toContainText("Everything is saved");
    expect(line.tries).toBe(tries);
    expect((await server.api(`/api/workbooks/${wb}/runtime`)).allocation.state).toBe("stopped");
    await run(other, "stop");
    await thereAfterReload(page);
  });
});
