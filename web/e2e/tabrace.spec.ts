// Switching tables while one is still opening: the table whose tab is selected is the one
// shown, whatever order the server's replies arrive in.

import { expect, test, type Page } from "@playwright/test";
import { Server, choose, menuCommand } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("a table that finishes opening after another tab was chosen does not replace it", async ({ page }) => {
  const wb = await server.createWorkbook("Tabs"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "people", sql: "SELECT id + 10 AS id FROM range(3) t(id)" });
  await ws.call("create_table_from_query", { name: "pets", sql: "SELECT id + 90 AS id FROM range(2) t(id)" });
  // Hold the reply with the records of "pets", and count the replies with those of "people".
  let releasePets: (() => void) | undefined;
  let petsId = -1, peopleRead = 0;
  const peopleIds = new Set<number>();
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    client.onMessage((m) => {
      const msg = JSON.parse(String(m));
      if (msg.op === "sheet_table_fetch" && msg.sheet === 1 && petsId === -1) petsId = msg.id;
      if (msg.op === "sheet_table_fetch" && msg.sheet === 0) peopleIds.add(msg.id);
      srv.send(m);
    });
    srv.onMessage((m) => {
      const msg = JSON.parse(String(m));
      if (msg.id === petsId && !releasePets) { releasePets = () => client.send(m); return; }
      if (peopleIds.has(msg.id)) peopleRead++;
      client.send(m);
    });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: "people", exact: true }).click();
  const value = page.locator(".formula-input");
  await expect(value).toHaveValue("10");
  const before = peopleRead;
  // Open pets, and go back to people before the records of pets have come.
  await page.getByRole("tab", { name: "pets", exact: true }).click();
  await expect.poll(() => !!releasePets).toBe(true);
  await page.getByRole("tab", { name: "people", exact: true }).click();
  await expect.poll(() => peopleRead).toBeGreaterThan(before);
  releasePets!();
  // The late reply for pets changes nothing: people stays, with its own records.
  await page.waitForTimeout(500);
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
  await expect(page.getByRole("tab", { name: "people", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".cell-ref")).toHaveText("A2");
  for (const id of ["10", "11", "12"]) {
    await expect(value).toHaveValue(id);
    await page.locator(".grid-host").press("ArrowDown");
  }
  await expect(value).toHaveValue("");
});

/** Hold back the server's answers that `held` picks, by the request they answer, until released. */
async function holdAnswers(page: Page, held: (request: { op: string }) => boolean) {
  const ids = new Set<number>(), sent: string[] = [];
  let open = false, kept: (() => void)[] = [];
  await page.routeWebSocket(/\/ws\//, (client) => {
    const srv = client.connectToServer();
    client.onMessage((m) => {
      const msg = JSON.parse(String(m));
      sent.push(msg.op);
      if (!open && held(msg)) ids.add(msg.id);
      srv.send(m);
    });
    srv.onMessage((m) => {
      if (!open && ids.has(JSON.parse(String(m)).id)) kept.push(() => client.send(m));
      else client.send(m);
    });
  });
  return {
    sent,
    waiting: () => kept.length,
    release: () => { open = true; for (const f of kept) f(); kept = []; },
  };
}

test("a new table does not open over the tab that was pressed while the sheets were read", async ({ page }) => {
  const wb = await server.createWorkbook("Make one"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "people", sql: "SELECT * FROM (VALUES (1, 'Ann'), (2, 'Bo'), (3, 'Bo')) v(id, name)" });
  let made = false;
  const answers = await holdAnswers(page, (m) => { made ||= m.op === "apply_transform"; return made && m.op === "sheets"; });
  await page.goto(`${server.url}/w/${wb}`);
  const people = page.getByRole("tab", { name: "people", exact: true }), rows = page.locator(".footer .row-count-text");
  await expect(rows).toHaveText("3 rows");
  await menuCommand(page, "Data", "Data tools…");
  const d = page.getByRole("dialog", { name: /Data tools/ });
  await choose(d.getByRole("combobox", { name: "Transform", exact: true }), "dedupe");
  await d.getByRole("textbox", { name: "Transform argument" }).fill("name");
  await d.getByRole("textbox", { name: "New table name" }).fill("people_unique");
  await d.getByRole("button", { name: "Create table", exact: true }).click();
  await expect(d).toBeHidden();
  await expect.poll(answers.waiting).toBeGreaterThan(0);
  // The tab that is open already is a choice like any other: stay here.
  await people.click();
  answers.release();
  const unique = page.getByRole("tab", { name: "people_unique", exact: true });
  await expect(unique).toBeVisible();
  await page.waitForTimeout(500);
  await expect(people).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("grid", { name: "Sheet people", exact: true })).toBeVisible();
  await expect(rows).toHaveText("3 rows");
  await unique.click();
  await expect(rows).toHaveText("2 rows");
  ws.close();
});

test("a new sheet does not open over the tab that was pressed while it was made", async ({ page }) => {
  const wb = await server.createWorkbook("Add one"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "people", sql: "SELECT id FROM range(3) t(id)" });
  await ws.call("create_table_from_query", { name: "pets", sql: "SELECT id FROM range(2) t(id)" });
  const answers = await holdAnswers(page, (m) => m.op === "sheet_create");
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".footer .row-count-text")).toHaveText("3 rows");
  await page.getByRole("button", { name: "New sheet", exact: true }).click();
  await page.getByRole("menuitem", { name: /^New sheet/ }).click();
  await expect.poll(answers.waiting).toBe(1);
  await page.getByRole("tab", { name: "pets", exact: true }).click();
  answers.release();
  await page.waitForTimeout(500);
  await expect(page.getByRole("tab", { name: "Sheet1", exact: true })).toBeVisible();
  await expect(page.getByRole("tab", { name: "pets", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".footer .row-count-text")).toHaveText("2 rows");
  ws.close();
});

test("a summary beside a table is not written on the sheet opened while it was counted", async ({ page }) => {
  const wb = await server.createWorkbook("Summary"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "people", sql: "SELECT * FROM (VALUES ('Ann', 1), ('Bo', 2), ('Bo', 3)) v(name, points)" });
  await ws.call("sheet_create", { name: "Notes" });
  const answers = await holdAnswers(page, (m) => m.op === "analyze");
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".footer .row-count-text")).toHaveText("3 rows");
  await menuCommand(page, "Data", /^Summarize/);
  const panel = page.getByRole("complementary", { name: /^Summarize/ });
  await choose(panel.getByRole("combobox", { name: "Put the result" }), "Beside the table");
  await panel.getByRole("button", { name: "Summarize", exact: true }).click();
  await expect.poll(answers.waiting).toBe(1);
  await page.getByRole("tab", { name: "Notes", exact: true }).click();
  answers.release();
  await expect(panel.getByRole("alert")).toContainText("Nothing was written: another sheet was opened. Go back to people");
  expect(answers.sent).not.toContain("sheet_place_summary");
  const notes = await ws.call("sheet_fetch", { sheet: 1, row_start: 0, row_count: 10, column_count: 20 });
  expect(notes.rows.flat().filter((c: unknown[] | null) => c?.[0])).toEqual([]);
  ws.close();
});

test("a tab held down opens, also when the tabs change before it is let go", async ({ page }) => {
  const wb = await server.createWorkbook("Held"), ws = await server.connect(wb);
  for (const name of ["people", "pets"]) await ws.call("create_table_from_query", { name, sql: "SELECT 1 AS a" });
  await page.goto(`${server.url}/w/${wb}`);
  const pets = page.getByRole("tab", { name: "pets", exact: true });
  await pets.hover();
  await page.mouse.down();
  await ws.call("sheet_create", { name: "Late" });
  await page.waitForTimeout(700);
  await page.mouse.up();
  await expect(pets).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("tab", { name: "Late", exact: true })).toBeVisible();
  ws.close();
});

test("Overwrite after a conflict changes the table that was edited, not the one open now", async ({ page }) => {
  const wb = await server.createWorkbook("Conflict"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "people", sql: "SELECT * FROM (VALUES ('Ann'), ('Bo')) v(name)" });
  await ws.call("create_table_from_query", { name: "pets", sql: "SELECT * FROM (VALUES ('Rex'), ('Tom')) v(name)" });
  await page.goto(`${server.url}/w/${wb}`);
  const value = page.locator(".formula-input");
  await expect(value).toHaveValue("Ann");
  // Someone else changes the cell while it is being edited.
  await page.locator(".grid-host").press("F2");
  const [people] = await ws.call("sheets"), view_id = people.tables[0].view_id;
  const { ids } = await ws.call("view_records", { view_id, start: 0, count: 1 });
  await ws.call("edit", { view_id, edits: [{ row: 0, record: ids[0], column: "name", value: "Theirs" }] });
  await page.keyboard.press("ControlOrMeta+A");
  await page.keyboard.type("Mine");
  await page.keyboard.press("Enter");
  const again = page.getByRole("button", { name: "Overwrite", exact: true });
  await expect(again).toBeVisible();
  await page.getByRole("tab", { name: "pets", exact: true }).click();
  await expect(value).toHaveValue("Rex");
  await again.click();
  const names = async (table: string) => (await ws.call("query", { sql: `SELECT name FROM ${table}` })).rows.flat().sort();
  await expect.poll(() => names("people")).toEqual(["Bo", "Mine"]);
  expect(await names("pets")).toEqual(["Rex", "Tom"]);
  ws.close();
});

test("a formula finished on another sheet is saved, whatever that sheet has in the same cell", async ({ page }) => {
  const wb = await server.createWorkbook("Two sheets"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "One" });
  await ws.call("sheet_create", { name: "Two" });
  await ws.call("sheet_set", { sheet: 1, inputs: [{ row: 0, column: 0, value: "5" }] });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("grid", { name: "Sheet One" })).toBeVisible();
  const bar = page.locator(".formula-input");
  await bar.click();
  await bar.pressSequentially("=");
  await page.getByRole("tab", { name: "Two", exact: true }).click();
  await expect(page.getByRole("grid", { name: "Sheet Two" })).toBeVisible();
  await bar.pressSequentially("Two!A1*2");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("grid", { name: "Sheet One" })).toBeVisible();
  await expect.poll(async () => (await ws.call("sheet_fetch", { sheet: 0, row_start: 0, row_count: 1, column_count: 1 })).rows[0]?.[0]?.[0]).toBe("10");
  ws.close();
});
