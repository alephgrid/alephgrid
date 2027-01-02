// What the tests of a lost connection (idleclose.spec.ts, outage.spec.ts) and of cells that come late
// (unseen.spec.ts) share: the page's connection in the hands of the test, what the page shows meanwhile, and its
// clock.

import { expect, type Page, type WebSocketRoute } from "@playwright/test";
import { goToCell, type Server } from "./server";

export type Frame = {
  id: number; op: string; mutation_id?: string; row_count?: number; column_count?: number;
  inputs?: { value: string }[]; edits?: { value: string; base?: unknown }[];
};

/** What the server tells the pages of a workbook that it closes for one of these reasons. */
export const CLOSED = { event: "workbook_closed", reason: "idle" };

/** The requests of these tests that change the workbook. */
const CHANGES = ["sheet_set", "sheet_fill", "sheet_insert_rows", "sheet_delete_rows", "step_undo", "edit"];
/** The requests that bring cells to the screen. */
const READS = ["sheet_fetch", "sheet_table_fetch", "fetch"];

/** A page's connection to the server, in the hands of the test. */
export class Line {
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
  /** What is answered in the server's place, by `op`, */
  answers: Record<string, () => unknown> = {};
  /** and the server's own words as the page hears them. */
  retell: (said: string) => string = (said) => said;
  private wanted = "";
  private lost = 0;
  private holds = false;
  private held: string[] = [];
  private page!: WebSocketRoute;
  private server!: WebSocketRoute;

  async tap(page: Page): Promise<void> {
    await page.routeWebSocket(/\/ws\//, (client) => {
      this.tries++;
      if (this.down) { void client.close(); return; }
      const server = client.connectToServer(), reads = new Set<number | undefined>();
      [this.page, this.server, this.held] = [client, server, []];
      client.onMessage((m) => {
        const frame = JSON.parse(String(m)) as Frame, answer = this.answers[frame.op];
        if (CHANGES.includes(frame.op)) this.sent.push(frame);
        if (READS.includes(frame.op) && !(frame.row_count === 1 && frame.column_count === 1)) reads.add(frame.id);
        if (answer) this.say({ id: frame.id, ok: true, result: answer() });
        else if (frame.op === this.wanted) { this.wanted = ""; this.caught = frame; } else server.send(m);
      });
      server.onMessage((m) => {
        const said = JSON.parse(String(m)) as { id?: number; event?: string }, heard = this.retell(String(m));
        if (said.event === CLOSED.event) this.told = said;
        if (said.id === this.lost) return;
        if (this.holds && reads.has(said.id)) this.held.push(heard); else client.send(heard);
      });
    });
  }

  /** Keep the next request with this `op` from the server. */
  intercept(op: string): void { this.wanted = op; this.caught = undefined; }
  /** It arrives after all, */
  pass(): void { this.server.send(JSON.stringify(this.caught)); }
  /** or it arrives and is carried out, but the answer is lost on its way back. */
  deliver(): void { this.lost = this.caught!.id; this.pass(); }

  /** From now on no cells come to the page, as on a very slow line. A read of one cell is answered: the page checks an
   *  entry with it, and shows nothing of that. */
  hold(): void { this.holds = true; }
  /** The cells come after all. */
  release(): void {
    this.holds = false;
    for (const m of this.held.splice(0)) this.page.send(m);
  }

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
export const refusedThenTold = (line: Line) => { line.refuse(); line.tell(); line.cut(); };
export const toldThenRefused = (line: Line) => { line.tell(); line.refuse(); line.cut(); };
export const neverAnswered = (line: Line) => { line.tell(); line.cut(); };

export const status = (page: Page) => page.locator(".status-text");
export const panel = (page: Page) => page.locator(".workbook-failure").first();
/** The mark of an open connection. It is not drawn beside "Not saved" and "Paused". */
export const connected = (page: Page) => page.locator(".status-dot.status-open");
/** The cell that is being typed in, */
export const editor = (page: Page) => page.getByRole("combobox", { name: "Edit cell" });
/** and why it was not saved. */
export const reason = (page: Page) => page.locator(".formula-problem");
/** Where the page says what it did not save when the entry has no cell any more. */
export const note = (page: Page) => page.locator(".entry-refused");
export const bar = (page: Page) => page.locator(".formula-input");
/** The selected cell. Its label says what the page has read there, also while something is typed over it. */
export const selected = (page: Page) => page.locator("[role=gridcell][aria-selected=true]");

/** What the page showed: its status, the text of the panel, and the text of the cell that is typed in. */
export type Shown = { status: string; panel: string | null; draft: string | null };

/** Note what the page shows, after every step that changed it, and every message that something went wrong. */
export async function listen(page: Page): Promise<void> {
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
    const errors: string[] = (window as unknown as { errors: string[] }).errors = [];
    new MutationObserver((changes) => {
      for (const x of changes.flatMap((c) => [...c.addedNodes])) if (x instanceof HTMLElement && x.matches(".toast-error")) errors.push(x.innerText);
      step.port2.postMessage(0);
    }).observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
  });
}

export const shown = (page: Page) => page.evaluate(() => (window as unknown as { shown: Shown[] }).shown);
/** The messages, in their order. */
export const errors = (page: Page) => page.evaluate(() => (window as unknown as { errors: string[] }).errors);

/** Three values were typed one after the other into `cells` of `sheet`, and each was refused, for the reason `why`: the
 *  cells hold `theirs`. The page asks about the first one, and that question stays. The others are in the note, and from
 *  there they are stored too: `mine` is there in the end. */
export async function noneIsLost(page: Page, { sheet, cells, typed, why, now, theirs, mine = typed }: {
  sheet: string; cells: string[]; typed: string[]; why: (cell: string) => string; now: () => Promise<unknown[]>; theirs: unknown[]; mine?: unknown[];
}): Promise<void> {
  const overwrite = page.getByRole("button", { name: "Overwrite" }), question = page.locator(".toast-error").filter({ has: overwrite, hasText: why(cells[0]) });
  await expect(question).toBeVisible();
  await expect(note(page)).toContainText(`${sheet}!${cells[1]}, “${typed[1]}”. Not saved: ${why(cells[1])}`);
  await expect(note(page)).toContainText("And 1 more");
  await expect(question).toBeVisible();
  expect(await now()).toEqual(theirs);
  await overwrite.click();
  await expect.poll(now).toEqual([mine[0], ...theirs.slice(1)]);
  for (const i of [1, 2]) {
    await note(page).getByRole("button", { name: `Correct ${sheet}!${cells[i]}` }).click();
    await expect(editor(page)).toHaveValue(typed[i]);
    await page.keyboard.press("Enter");
  }
  await expect.poll(now).toEqual(mine);
  await expect(note(page)).toBeHidden();
}

/** From then on the status never said "Saved", or only with the entry open again in its cell. */
export async function neverCalledSaved(page: Page, since: number): Promise<void> {
  const said = (await shown(page)).slice(since);
  expect(said.filter((x) => x.status === "Saved" && x.draft === null), 'the page said "Saved"').toEqual([]);
}

export async function ready(page: Page): Promise<void> {
  await expect(connected(page)).toBeVisible();
  await expect(page.getByRole("grid", { name: /^Sheet / })).toHaveAttribute("aria-colcount", /\d+/);
}

export type Call = [op: string, params: Record<string, unknown>];
export const inA1 = (value: string): Call => ["sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value }] }];

/** A page on a new workbook with one empty sheet, or with what `first` puts there. */
export async function open(page: Page, server: Server, name: string, first?: Call): Promise<{ wb: string; line: Line }> {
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

/** Go to a cell of column A, and wait until the page has read it: about what is entered over a cell that was not
 *  read yet it asks first (unseen.spec.ts). Only for a page that is connected: a paused one reads nothing
 *  more. */
export async function goTo(page: Page, row: number): Promise<void> {
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < row; i++) await page.keyboard.press("ArrowDown");
  await expect(selected(page)).toHaveAttribute("aria-label", new RegExp(`^A${row + 1}: (?!loading)`));
}

export async function enter(page: Page, row: number, text: string): Promise<void> {
  await goTo(page, row);
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
}

/** Enter `text` in A1. What the page sends for it first does not reach the server. */
export async function enterLate(page: Page, line: Line, text = "41", op = "sheet_set"): Promise<void> {
  line.intercept(op);
  await enter(page, 0, text);
  await expect.poll(() => line.caught?.op).toBe(op);
}

/** The first cells of column A as they are stored: A1 and A2, or more. */
export async function stored(server: Server, wb: string, count = 2): Promise<(string | null)[]> {
  const ws = await server.connect(wb);
  try {
    const { rows } = await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: count, column_count: 1 });
    return Array.from({ length: count }, (_, r) => rows[r]?.[0]?.[0] ?? null);
  } finally { ws.close(); }
}

/** A Table "trips" with so many records: 1 and "old1", 2 and "old2"... */
export const trips = (count: number): Call =>
  ["create_table_from_query", { name: "trips", sql: `SELECT i AS id, 'old' || i AS city FROM range(1, ${count + 1}) t(i)` }];

/** Its records as they are stored, each as "1,old1". */
export const tripsNow = async (server: Server, wb: string) => (await server.exportCsv(wb, { table: "trips" })).trim().split("\n").slice(1);

/** Somebody else changes it. */
export async function changeTrips(server: Server, wb: string, op: string, params: Record<string, unknown>): Promise<void> {
  const ws = await server.connect(wb), { view_id } = await ws.call("open_view", { spec: { table: "trips", sort: [], filters: [] } });
  await ws.call(op, { view_id, ...params });
  ws.close();
}

/** Open its sheet and go to a cell, which the page has read then. */
export async function goToTrips(page: Page, cell: string, shows: string): Promise<void> {
  await page.getByRole("tab", { name: "trips", exact: true }).click();
  await expect(bar(page)).toHaveValue("1");
  await goToCell(page, cell);
  await expect(selected(page)).toHaveAttribute("aria-label", new RegExp(`^${cell}, .*: ${shows}$`));
}

/** Stop the page's clock. From here on its time passes only as the test says, however slow the machine is. */
export async function stopClock(page: Page): Promise<void> {
  // It can only be stopped at a time that is still to come.
  await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 60_000);
}

/** The person goes on, with a key where the page waits for one. */
export async function goOn(page: Page): Promise<void> {
  await expect.poll(async () => await connected(page).count() > 0 || await panel(page).isVisible()).toBe(true);
  if (!await connected(page).count()) await page.keyboard.press("ArrowDown");
  await expect(connected(page)).toHaveCount(1, { timeout: 20_000 });
}
