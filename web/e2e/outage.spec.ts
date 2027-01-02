// A connection that is gone for longer than the page holds a change: 30 seconds on a team server (#439, #449).
// The change is given up then, and the person is told. What they did after it waits behind it. A typed value
// goes on: the server compares it with what its cell showed. A fill, a deleted row and Undo are compared with
// nothing, and they were made on top of something that is not there. So they are given up too.
// A formula that was refused, or that could not be checked in that time, comes back to the person. It keeps its
// place, and what its cell held, of the moment when it was typed. So Enter replaces nothing else.
// So does a value that was typed over an entry of one's own that is given up: what its cell held is what was there
// before both.
//
// The page's requests are in the hands of the test, and so is its clock (line.ts).

import { expect, test, type Locator, type Page } from "@playwright/test";
import { Server, menuItem } from "./server";
import {
  bar, changeTrips, connected, editor, enter, enterLate, errors, goOn, goTo, goToTrips, neverCalledSaved, noneIsLost, note, open, reason, selected, shown,
  status, stopClock, stored, trips, tripsNow, type Call, type Line,
} from "./line";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

/** A command from the menu of the selected row. */
const inRowMenu = async (page: Page, name: RegExp) => {
  await page.keyboard.press("Shift+F10");
  await (await menuItem(page, name)).first().press("Enter");
};

const inColumnA = (row: number, ...values: string[]): Call =>
  ["sheet_set", { sheet: 0, inputs: values.map((value, i) => ({ row: row + i, column: 0, value })) }];

/** Somebody else changes the sheet. */
async function other(wb: string, ...call: Call): Promise<void> {
  const ws = await server.connect(wb);
  await ws.call(...call);
  ws.close();
}

/** The connection is gone for so many seconds; `meanwhile` is done in the middle. A change that waits from the
 *  start is given up after 30 seconds. One that is made in the middle could be held until the end.
 *  Returns from where on `shown` tells what the page said since. */
async function outage(page: Page, line: Line, meanwhile: () => Promise<void> = async () => {}, seconds = 35): Promise<number> {
  await stopClock(page);
  const since = (await shown(page)).length;
  line.down = true;
  line.cut();
  await expect(status(page)).toHaveText(/^Not saved/);
  await page.clock.runFor(seconds * 500);
  await meanwhile();
  await page.clock.runFor(seconds * 500);
  line.down = false;
  // The page tries to connect every 3 seconds.
  await page.clock.runFor(3_000);
  await page.clock.resume();
  await expect(connected(page)).toHaveCount(1, { timeout: 20_000 });
  return since;
}

/** What stands in A1 and A2, and what somebody else enters there. They change A2 as well: the page shows there
 *  that it has read both. */
const before = inColumnA(0, "40", "333"), entered = inColumnA(0, "55", "334");

/** The page has read 55 in A1. What is typed lies over it, so the person does not see it. */
const showsTheirs = (page: Page) => expect(selected(page)).toHaveAttribute("aria-label", /^A1: 55/);

/** The question that comes before something of somebody else is replaced. */
const question = (page: Page) => page.locator(".toast-error").filter({ hasText: "omeone else changed" });
/** All is saved: also what was entered last. */
const saved = (page: Page) => page.locator(".status-text").filter({ hasText: /^Saved$/ });

/** Somebody else entered 55 in its cell: the page asks before it replaces that. */
async function asksFirst(page: Page, wb: string): Promise<void> {
  await expect(question(page).or(saved(page)).first()).toBeVisible();
  expect(await stored(server, wb)).toEqual(["55", "334"]);
  await expect(question(page)).toContainText("changed A1");
  await question(page).getByRole("button", { name: "Overwrite" }).click();
  await expect.poll(() => stored(server, wb)).toEqual(["42", "334"]);
}

test.describe("when 41 in A1 is given up", () => {
  /** What was done after it is given up too, and the page says so. `left` is what stays in A1 and A2. */
  async function givenUpToo(page: Page, wb: string, line: Line, since: number, left: (string | null)[]): Promise<void> {
    await expect(status(page)).toHaveText(/^(Not saved|Saved)$/);
    expect(await stored(server, wb)).toEqual(left);
    await expect(status(page)).toHaveText("Not saved");
    await neverCalledSaved(page, since);
    // A message for each, or one for both.
    const said = async () => (await errors(page)).join(" | ");
    await expect.poll(said, { message: "what the page said" }).toMatch(/(saved|lost).*\|.*(saved|lost)|\b(2|two|both|changes)\b/is);
    // Nothing is left that waits: it would be stored before this.
    await enter(page, 2, "9");
    await expect.poll(() => stored(server, wb, 3)).toEqual([...left, "9"]);
    await expect(status(page)).toHaveText("Saved");
    expect(line.sent.filter((x) => x.op !== "sheet_set"), "what was given up, and sent").toEqual([]);
  }

  test("a fill that waits behind it is given up too, and is not put over what somebody else entered", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "A fill");
    await enterLate(page, line);
    // A2 is selected now.
    await page.keyboard.press("ControlOrMeta+d");
    const since = await outage(page, line, () => other(wb, ...inColumnA(1, "theirs")));
    await givenUpToo(page, wb, line, since, [null, "theirs"]);
  });

  test("a row that was deleted after it is not deleted, with what somebody else entered there", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "A deleted row");
    await enterLate(page, line);
    const since = await outage(page, line, async () => {
      await other(wb, ...inColumnA(1, "theirs"));
      await inRowMenu(page, /^Delete row/);
    });
    await givenUpToo(page, wb, line, since, [null, "theirs"]);
  });

  test("Undo that was meant for it takes back nothing else", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Undo");
    await enter(page, 1, "5");
    await expect(status(page)).toHaveText("Saved");
    await enterLate(page, line);
    await page.keyboard.press("ControlOrMeta+z");
    await givenUpToo(page, wb, line, await outage(page, line), [null, "5"]);
  });

  const twenty = Array.from({ length: 20 }, (_, i) => String(i + 1));
  /** Type them one below the other. The first does not reach the server. */
  async function typeTwenty(page: Page, line: Line, op: string): Promise<void> {
    line.intercept(op);
    for (const text of twenty) {
      await page.keyboard.type(text);
      await page.keyboard.press("Enter");
    }
    await expect.poll(() => line.caught?.op).toBe(op);
  }
  /** The page sent each of them once, in the order in which they were typed. */
  const sentInOrder = (line: Line) => expect(line.sent.flatMap((x) => (x.inputs ?? x.edits)!.map((i) => i.value))).toEqual(twenty);

  test("the values that were typed after it go on, in their order, and replace nothing of others", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Twenty values");
    await goTo(page, 0);
    await typeTwenty(page, line, "sheet_set");
    await outage(page, line, () => other(wb, ...inColumnA(1, "theirs")));
    await expect.poll(() => stored(server, wb, 20)).toEqual([null, "theirs", ...twenty.slice(2)]);
    sentInOrder(line);
  });

  test("so do the records of a Table that were typed over", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Twenty records", trips(20));
    await goToTrips(page, "B2", "old1");
    await typeTwenty(page, line, "edit");
    await outage(page, line, () => changeTrips(server, wb, "edit", { edits: [{ row: 1, column: "city", value: "theirs" }] }));
    await expect.poll(() => tripsNow(server, wb)).toEqual(["1,old1", "2,theirs", ...twenty.slice(2).map((x) => `${x},${x}`)]);
    sentInOrder(line);
  });

  test('the page says "Not saved" until something is saved that was entered after the loss', async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Not saved");
    await enterLate(page, line);
    await enter(page, 2, "5");
    const since = await outage(page, line);
    // This one was entered before the loss.
    await expect.poll(() => stored(server, wb, 3)).toEqual([null, null, "5"]);
    await expect(status(page)).toHaveText("Not saved");
    await expect(status(page)).toHaveAttribute("title", /lost/);
    await neverCalledSaved(page, since);
    await enter(page, 1, "6");
    await expect.poll(() => stored(server, wb, 3)).toEqual([null, "6", "5"]);
    await expect(status(page)).toHaveText("Saved");
  });
});

test.describe("what was typed over an entry that is given up comes back in a note, and from there it", () => {
  /** Enter went on to the next cell: back, and over what was entered just before. */
  async function typeOver(page: Page, text: string): Promise<void> {
    await page.keyboard.press("ArrowUp");
    await page.keyboard.type(text);
    await page.keyboard.press("Enter");
  }

  /** The person takes it from the note. The selected cell, the one below, `shows` before that the page has read
   *  what somebody else did. */
  async function takeIt(page: Page, text: string, shows: RegExp): Promise<void> {
    await expect(note(page)).toContainText(`“${text}”`);
    await expect(selected(page)).toHaveAttribute("aria-label", shows);
    await note(page).getByRole("button", { name: /^Correct/ }).click();
    await expect(editor(page)).toHaveValue(text);
  }

  test("is stored without a question, but does not replace what somebody else entered meanwhile", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Typed over", before);
    await enterLate(page, line);
    await typeOver(page, "43");
    await outage(page, line);
    await takeIt(page, "43", /^A2: 333/);
    await page.keyboard.press("Enter");
    await expect.poll(() => stored(server, wb)).toEqual(["43", "333"]);
    await expect(question(page)).toHaveCount(0);
    // Once more, and somebody else enters 55 there.
    await enterLate(page, line);
    await typeOver(page, "42");
    await outage(page, line, () => other(wb, ...entered));
    await takeIt(page, "42", /^A2: 334/);
    await showsTheirs(page);
    await page.keyboard.press("Enter");
    await asksFirst(page, wb);
  });

  test("is not stored in another row when somebody else put one in above", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "A row above", before);
    await enterLate(page, line);
    await typeOver(page, "42");
    await outage(page, line, () => other(wb, "sheet_insert_rows", { sheet: 0, at: 0, count: 1 }));
    await takeIt(page, "42", /^A2: 40/);
    await page.keyboard.press("Enter");
    await expect(note(page).or(saved(page)).filter({ visible: true }).first()).toBeVisible();
    expect(await stored(server, wb, 3)).toEqual([null, "40", "333"]);
    await expect(note(page)).toContainText("“42”");
    await expect(note(page)).toContainText("Not saved");
  });

  /** The city of the first of four records is typed over twice, and the first time is given up. */
  async function typeOverTwice(page: Page, name: string, meanwhile: (wb: string) => Promise<void>, shows: RegExp): Promise<string> {
    await page.clock.install();
    const { wb, line } = await open(page, server, name, trips(4));
    await goToTrips(page, "B2", "old1");
    line.intercept("edit");
    await page.keyboard.type("first");
    await page.keyboard.press("Enter");
    await expect.poll(() => line.caught?.op).toBe("edit");
    await typeOver(page, "second");
    await outage(page, line, () => meanwhile(wb));
    await takeIt(page, "second", shows);
    return wb;
  }

  test("does not replace what somebody else entered in its record of a Table", async ({ page }) => {
    const edits = [0, 1].map((row) => ({ row, column: "city", value: `theirs ${row + 1}` }));
    const wb = await typeOverTwice(page, "Typed over in a Table", (wb) => changeTrips(server, wb, "edit", { edits }), /^B3, city: theirs 2/);
    await page.keyboard.press("Enter");
    await expect(question(page).or(saved(page)).first()).toBeVisible();
    expect(await tripsNow(server, wb)).toEqual(["1,theirs 1", "2,theirs 2", "3,old3", "4,old4"]);
    await question(page).getByRole("button", { name: "Overwrite" }).click();
    await expect.poll(() => tripsNow(server, wb)).toEqual(["1,second", "2,theirs 2", "3,old3", "4,old4"]);
  });

  test("is not stored in another record of a Table when somebody else put one in above", async ({ page }) => {
    const wb = await typeOverTwice(page, "A record above", (wb) => changeTrips(server, wb, "insert_rows", { at: 0, count: 1 }), /^B3, city: old1/);
    await page.keyboard.press("Enter");
    await expect(note(page).or(saved(page)).filter({ visible: true }).first()).toBeVisible();
    // It is in its own record, or kept and told. The new one stays empty.
    const [added, own] = await tripsNow(server, wb);
    expect(added).toBe(",");
    expect(own).toBe(await note(page).isVisible() ? "1,old1" : "1,second");
  });
});

test.describe("when the connection is back before anything is given up", () => {
  test("another entry in the same cell, and a fill, come after the first entry", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "One after the other");
    await enterLate(page, line);
    await page.keyboard.press("ArrowUp");
    await page.keyboard.type("42");
    await page.keyboard.press("Enter");
    await page.keyboard.press("ControlOrMeta+d");
    await outage(page, line, undefined, 10);
    await expect.poll(() => stored(server, wb)).toEqual(["42", "42"]);
    // The first one is sent again.
    expect(line.sent.map((x) => x.inputs?.[0].value ?? x.op)).toEqual(["41", "41", "42", "sheet_fill"]);
  });

  test("a row that is put in comes after the values that were typed before it: they move with their rows", async ({ page }) => {
    await page.clock.install();
    const { wb, line } = await open(page, server, "A new row");
    await enterLate(page, line);
    // From A2 to A3: two rows below 41.
    await page.keyboard.press("ArrowDown");
    await page.keyboard.type("5");
    await page.keyboard.press("Enter");
    await page.keyboard.press("ControlOrMeta+Home");
    await outage(page, line, () => inRowMenu(page, /^Insert row above/), 10);
    await expect.poll(() => stored(server, wb, 4)).toEqual([null, "41", null, "5"]);
  });
});

test("three values typed without a connection over what somebody else changed meanwhile: one is asked about, the others are in the note, and none is lost", async ({ page }) => {
  const { wb, line } = await open(page, server, "Three values", inColumnA(0, "40", "333", "7")), typed = ["41", "42", "43"], theirs = ["55", "334", "8"];
  await goTo(page, 2);
  await goTo(page, 0);
  line.down = true;
  line.cut();
  await expect(connected(page)).toHaveCount(0);
  await other(wb, ...inColumnA(0, ...theirs));
  for (const value of typed) {
    await page.keyboard.type(value);
    await page.keyboard.press("Enter");
  }
  await expect(status(page)).toHaveText(/^Not saved yet/);
  line.down = false;
  await goOn(page);
  await noneIsLost(page, { sheet: "Sheet1", cells: ["A1", "A2", "A3"], typed, why: (cell) => `someone else changed ${cell}`, now: () => stored(server, wb, 3), theirs });
});

test("a change is given up after 30 seconds too when the clock of the computer is set back meanwhile", async ({ page }) => {
  await page.clock.install();
  const { line } = await open(page, server, "Set back");
  await enterLate(page, line);
  await stopClock(page);
  line.down = true;
  line.cut();
  await expect(status(page)).toHaveText(/^Not saved yet/);
  await page.clock.setSystemTime(await page.evaluate(() => Date.now()) - 60 * 60_000);
  await page.clock.runFor(29_000);
  await expect(status(page)).toHaveText(/^Not saved yet/);
  await page.clock.runFor(2_000);
  await expect(status(page)).toHaveText("Not saved");
});

test.describe("a formula that comes back", () => {
  const CHECK = "sheet_check_formula";
  const rowDeleted: Call = ["sheet_delete_rows", { sheet: 0, at: 0, count: 1 }];

  /** `formula` is entered over 40 in A1. The page asks whether it can be read, and gets no answer. */
  async function asked(page: Page, formula: string, where: (page: Page) => Locator): Promise<{ wb: string; line: Line; field: Locator }> {
    await page.clock.install();
    const { wb, line } = await open(page, server, "Comes back", before), field = where(page);
    line.intercept(CHECK);
    await goTo(page, 0);
    if (where === bar) await field.fill(formula); else await page.keyboard.type(formula);
    await field.press("Enter");
    await expect.poll(() => line.caught?.op).toBe(CHECK);
    return { wb, line, field };
  }

  /** The connection is gone for a moment. The page comes back, reads what somebody else did, and asks again. This
   *  time the test has the answer. */
  async function askedAgain(page: Page, line: Line, wb: string, theirs: Call): Promise<void> {
    await outage(page, line, async () => { await other(wb, ...theirs); line.intercept(CHECK); }, 10);
    await expect.poll(() => line.caught?.op, { message: "the page asks again" }).toBe(CHECK);
    await expect(selected(page)).toHaveAttribute("aria-label", theirs === entered ? /^A2: 334/ : /^A2: empty/);
  }

  /** The answer says that it cannot be read. The person corrects it. */
  async function correct(page: Page, line: Line, field: Locator): Promise<void> {
    line.pass();
    await expect(field).toHaveValue("=40+");
    await expect(reason(page)).toContainText("a value is missing");
    await field.fill("=40+2");
    await field.press("Enter");
  }

  /** It could not be checked in time. The person presses Enter again. */
  async function again(page: Page, field: Locator): Promise<void> {
    await expect(field).toHaveValue("=40+2");
    await expect(reason(page)).toContainText("Formula not saved");
    await field.press("Enter");
  }

  /** Somebody else deleted its row: 333 stands in A1 now, and stays. The page says what was not saved. */
  async function saysSo(page: Page, wb: string): Promise<void> {
    await expect(note(page)).toContainText("“=40+2”");
    await expect(note(page)).toContainText("Not saved");
    expect(await stored(server, wb)).toEqual(["333", null]);
  }

  test("does not replace what somebody else entered while it could not be checked", async ({ page }) => {
    const { wb, line, field } = await asked(page, "=40+2", editor);
    await outage(page, line, () => other(wb, ...entered));
    await showsTheirs(page);
    await again(page, field);
    await asksFirst(page, wb);
  });

  test("is not stored in another row when somebody else deleted its own while it could not be checked", async ({ page }) => {
    const { wb, line, field } = await asked(page, "=40+2", bar);
    await askedAgain(page, line, wb, rowDeleted);
    // The page has read the sheet again before it gives up.
    await outage(page, line);
    await again(page, field);
    await saysSo(page, wb);
  });

  test("does not replace what somebody else entered meanwhile when it could not be read, and is corrected", async ({ page }) => {
    const { wb, line, field } = await asked(page, "=40+", bar);
    await askedAgain(page, line, wb, entered);
    await correct(page, line, field);
    await asksFirst(page, wb);
  });

  test("is not stored in another row when it could not be read, and is corrected", async ({ page }) => {
    const { wb, line, field } = await asked(page, "=40+", editor);
    await askedAgain(page, line, wb, rowDeleted);
    await correct(page, line, field);
    await saysSo(page, wb);
  });

  test("does not replace it either when the person was typing elsewhere, and takes it from the note to correct it", async ({ page }) => {
    const { wb, line } = await asked(page, "=40+", editor);
    await askedAgain(page, line, wb, entered);
    await page.keyboard.type("7");
    await expect(editor(page)).toHaveValue("7");
    line.pass();
    await expect(note(page)).toContainText("“=40+”");
    await expect(editor(page)).toHaveValue("7");
    await page.keyboard.press("Escape");
    await note(page).getByRole("button", { name: /^Correct/ }).click();
    await expect(editor(page)).toHaveValue("=40+");
    await editor(page).fill("=40+2");
    await editor(page).press("Enter");
    await asksFirst(page, wb);
  });

  test("does not replace what somebody else enters while it is corrected", async ({ page }) => {
    const { wb } = await open(page, server, "While it is corrected", before);
    await enter(page, 0, "=40+");
    await expect(reason(page)).toContainText("a value is missing");
    await other(wb, ...entered);
    await showsTheirs(page);
    await editor(page).fill("=40+2");
    await editor(page).press("Enter");
    await asksFirst(page, wb);
  });

  test("is not stored in another record of a Table when somebody else deleted its own", async ({ page }) => {
    const { wb, line } = await open(page, server, "A deleted record", trips(4));
    await goToTrips(page, "B3", "old2");
    await page.keyboard.type("=1+2");
    await page.keyboard.press("Enter");
    // A record holds values.
    await expect(reason(page)).toBeVisible();
    await expect(editor(page)).toHaveValue("=1+2");
    await changeTrips(server, wb, "delete_rows", { start: 1, count: 1 });
    await expect(selected(page)).toHaveAttribute("aria-label", /^B3, city: old3/);
    await editor(page).fill("new");
    await editor(page).press("Enter");
    await expect(note(page)).toContainText("“new”");
    await expect(note(page)).toContainText("Not saved");
    expect(line.sent).toEqual([]);
    expect(await tripsNow(server, wb)).toEqual(["1,old1", "3,old3", "4,old4"]);
  });
});

test("a value that a Table does not take, and that is corrected, stays with its record when one above was deleted", async ({ page }) => {
  await page.clock.install();
  const { wb, line } = await open(page, server, "Its own record", trips(4));
  // The number of the second record.
  await goToTrips(page, "A3", "2");
  line.intercept("edit");
  await page.keyboard.type("two");
  await page.keyboard.press("Enter");
  await expect.poll(() => line.caught?.op).toBe("edit");
  await outage(page, line, async () => { await changeTrips(server, wb, "delete_rows", { start: 0, count: 1 }); line.intercept("edit"); }, 10);
  await expect.poll(() => line.caught?.op, { message: "it is sent again" }).toBe("edit");
  // The page has read the Table again: A4 is selected, and the records moved up by one.
  await expect(selected(page)).toHaveAttribute("aria-label", /^A4, id: 4/);
  line.pass();
  await expect(editor(page)).toHaveValue("two");
  await editor(page).fill("22");
  await editor(page).press("Enter");
  await expect.poll(() => tripsNow(server, wb)).toEqual(["22,old2", "3,old3", "4,old4"]);
});
