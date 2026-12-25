// The guided tour (docs/DESIGN.md, "Guided tour"): it never starts by itself under automation,
// `?tour` starts it, and it walks the real screens from sample data to a reverted agent change,
// moving on only when the person did what a step asks. The Sample agent's change goes through
// the normal changeset path: pending until a person signs it off, its connection revoked.

import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { Server, moreTool } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
});

const TOTAL = 14;
const card = (page: Page) => page.locator(".tour-card");

async function atStep(page: Page, n: number, title: string): Promise<void> {
  await expect(card(page).locator(".tour-progress")).toHaveText(`Step ${n} of ${TOTAL}`);
  await expect(card(page).getByRole("heading", { name: title })).toBeVisible();
}

const saved = (page: Page) => page.evaluate(() => JSON.parse(localStorage.getItem("alephgrid-tour") ?? "null"));

test("the tour never starts by itself under automation", async ({ page }) => {
  await page.goto(server.url);
  await expect(page.getByRole("region", { name: "Get started" })).toBeVisible();
  await expect(page.getByRole("region", { name: "Get started" }).getByRole("button", { name: "Take the tour" })).toBeVisible();
  await page.waitForTimeout(500);
  await expect(card(page)).toHaveCount(0);
  expect(await saved(page)).toBeNull();
});

test("the tour walks from sample data to a signed, then reverted, agent change", async ({ page }) => {
  test.setTimeout(240_000);
  await page.goto(`${server.url}/?tour`);
  await expect(page).toHaveURL(`${server.url}/`);
  await atStep(page, 1, "Bring in data");
  const dialog = page.getByRole("dialog", { name: "Bring in data" });
  await expect(dialog).toBeFocused();
  await expect(dialog).toContainText("Click “Sample: US flights”.");
  const axe = await new AxeBuilder({ page }).include(".tour-card").analyze();
  expect(axe.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id)).toEqual([]);
  // Informational steps have Next; this one waits for the click.
  await expect(card(page).getByRole("button", { name: "Next" })).toHaveCount(0);
  await page.getByRole("button", { name: "Sample: US flights" }).click();

  await expect(page).toHaveURL(/\/w\//);
  await atStep(page, 2, "A table of any size");
  await expect(card(page)).toContainText("10,000,000 rows", { timeout: 60_000 });
  await card(page).getByRole("button", { name: "Next" }).click();

  await atStep(page, 3, "Query it");
  await moreTool(page, "SQL");
  await atStep(page, 4, "Run the query");
  await page.locator(".sql-actions").getByRole("button", { name: "Run", exact: true }).click();
  await atStep(page, 5, "Read the result");
  await expect(page.getByRole("region", { name: "Query results" }).getByRole("table")).toBeVisible();
  await page.getByRole("button", { name: "Alephgrid — all workbooks" }).click();

  await expect(page).toHaveURL(`${server.url}/`);
  await atStep(page, 6, "Connect an agent");
  await page.getByRole("region", { name: "Get started" }).getByRole("button", { name: "Agent connections…" }).click();
  await atStep(page, 7, "Make a connection");
  const agents = page.getByRole("dialog", { name: /^Agent connections/ });
  await agents.getByRole("textbox", { name: "Connection name" }).fill("Claude on my laptop");
  await agents.getByRole("button", { name: "Create connection" }).click();
  await atStep(page, 8, "See a proposal");
  await expect(agents.getByRole("textbox", { name: "Claude Code" })).toHaveValue(/claude mcp add/);
  await card(page).getByRole("button", { name: "Propose a sample change" }).click();

  // The tour closes the dialog; Review now counts the change.
  await atStep(page, 9, "Open Review");
  await expect(agents).toHaveCount(0);
  await expect(card(page)).toContainText("Sample: invoices");
  await page.getByRole("link", { name: /^Review/ }).click();
  await atStep(page, 10, "Pick the change");
  await page.getByRole("link", { name: /Mark 4 invoices paid/ }).click();

  await expect(page).toHaveURL(/\/review\/[^/]+\/[^/]+$/);
  await atStep(page, 11, "Read the redline");
  await expect(page.getByRole("table", { name: "Changes to invoices" })).toContainText("INV-1043");
  await expect(page.getByText("proposed by Sample agent", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Approve…" }).click();
  await atStep(page, 12, "Sign it off");
  await page.getByRole("dialog", { name: "Sign off this change" }).getByRole("button", { name: "Sign and apply" }).click();
  await atStep(page, 13, "The receipt");
  await expect(page.getByRole("region", { name: "Receipt" })).toContainText("Signed and applied");
  await page.getByRole("button", { name: "Revert", exact: true }).click();
  await atStep(page, 14, "That is the loop");
  await card(page).getByRole("button", { name: "Done" }).click();
  await expect(card(page)).toHaveCount(0);
  expect((await saved(page)).status).toBe("done");

  // On the server: one changeset by the Sample agent, applied then reverted; the agent's
  // connection is revoked, reads one workbook and only reads and proposes.
  const list = await (await fetch(`${server.url}/api/workbooks`)).json() as { id: string; name: string }[];
  const sample = list.find((w) => w.name === "Sample: invoices")!;
  const changesets = await (await fetch(`${server.url}/api/workbooks/${sample.id}/changesets`)).json() as { state: string; proposer: string; title: string }[];
  expect(changesets.map((c) => [c.state, c.title])).toEqual([["reverted", "Mark 4 invoices paid from the 4 Dec bank statement"]]);
  const conns = await (await fetch(`${server.url}/api/agents`)).json() as { id: string; name: string; revoked_at?: number; scopes: string[]; workbooks?: string[] }[];
  const bot = conns.find((c) => c.name === "Sample agent")!;
  expect(changesets[0].proposer).toBe(`agent:${bot.id}`);
  expect(bot.revoked_at).toBeTruthy();
  expect(bot.scopes).toEqual(["read", "propose"]);
  expect(bot.workbooks).toEqual([sample.id]);

  // Finished: it does not come back by itself.
  await page.goto(server.url);
  await expect(page.getByRole("heading", { name: "All workbooks" })).toBeVisible();
  await page.waitForTimeout(500);
  await expect(card(page)).toHaveCount(0);
});

test("the card keeps keyboard focus when it is drawn again within a step", async ({ page }) => {
  // The hub waits for the agents list: the card says so, then draws the step's own words.
  let release = () => {};
  const held = new Promise<void>((ok) => { release = ok; });
  await page.route("**/api/agents", async (route) => { await held; await route.continue(); });
  await page.goto(`${server.url}/?tour`);
  await atStep(page, 1, "Bring in data");
  await expect(card(page)).toContainText("Loading your workbooks…");
  await expect(card(page)).toBeFocused();
  await page.keyboard.press("Tab");
  const skip = card(page).getByRole("button", { name: "Skip tour" });
  await expect(skip).toBeFocused();
  release();
  await expect(card(page)).toContainText("Click “Sample: US flights”.");
  await expect(skip).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(page.getByRole("button", { name: "Sample: US flights" })).toBeFocused();
});

test("keyboard, Escape, Help menu, command palette, reload and the screen a step is on", async ({ page }) => {
  const wb = await server.createWorkbook("Tour keys"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "t", sql: "SELECT i AS n, 'x' || i AS label FROM range(30) r(i)" });
  ws.close();
  await page.goto(`${server.url}/?tour`);
  await atStep(page, 1, "Bring in data");
  // Tab moves through the card, then to the step's element; Escape ends the tour.
  await page.keyboard.press("Tab");
  await expect(card(page).getByRole("button", { name: "Skip tour" })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(page.getByRole("button", { name: "Sample: US flights" })).toBeFocused();
  await card(page).getByRole("button", { name: "Skip tour" }).focus();
  await page.keyboard.press("Escape");
  await expect(card(page)).toHaveCount(0);
  expect((await saved(page)).status).toBe("skipped");
  await page.reload();
  await expect(page.getByRole("heading", { name: "All workbooks" })).toBeVisible();
  await expect(card(page)).toHaveCount(0);

  // From a workbook's Help menu: the data is there, so the tour starts at its table.
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("tab", { name: /^t/ })).toHaveAttribute("aria-selected", "true");
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "Help", exact: true }).click();
  await page.getByRole("menuitem", { name: "Take the tour" }).click();
  await atStep(page, 2, "A table of any size");
  await expect(card(page)).toContainText("30 rows");
  await expect(page.getByRole("dialog", { name: "A table of any size" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(card(page)).toHaveCount(0);

  // The command palette starts it too; a reload resumes the same step.
  await page.locator(".grid-host").click({ position: { x: 200, y: 120 } });
  await page.keyboard.press("ControlOrMeta+Shift+k");
  await page.getByRole("combobox", { name: "Search commands" }).fill("Take the tour");
  await page.keyboard.press("Enter");
  await atStep(page, 2, "A table of any size");
  await page.reload();
  await atStep(page, 2, "A table of any size");

  // Away from the step's screen, the card says where it continues and goes there.
  await page.getByRole("button", { name: "Alephgrid — all workbooks" }).click();
  await expect(page).toHaveURL(`${server.url}/`);
  await expect(card(page)).toContainText("This step is on the workbook.");
  await card(page).getByRole("button", { name: "Go to the workbook" }).click();
  await expect(page).toHaveURL(new RegExp(`/w/${wb}$`));
  await atStep(page, 2, "A table of any size");
  await expect(card(page).getByRole("button", { name: "Next" })).toBeVisible();

  // Back to a step whose action already happened: it waits until the person acts again.
  await card(page).getByRole("button", { name: "Next" }).click();
  await atStep(page, 3, "Query it");
  await moreTool(page, "SQL");
  await atStep(page, 4, "Run the query");
  await card(page).getByRole("button", { name: "Back" }).click();
  await page.waitForTimeout(800);
  await atStep(page, 3, "Query it");
  await card(page).getByRole("button", { name: "Skip tour" }).click();
  await expect(card(page)).toHaveCount(0);
});

test.describe("with accounts", () => {
  const accounts = new Server(["--auth", "accounts"]);
  test.beforeAll(async () => accounts.start());
  test.afterAll(async () => accounts.dispose());

  test("the sample goes into a space of the person's own, where they may sign it off", async ({ page }) => {
    await page.goto(accounts.url);
    await expect(page).toHaveURL(/\/setup$/);
    await page.getByLabel("Setup code").fill(/setup code (\S+)/.exec(accounts.output)![1]);
    await page.getByLabel("Your name").fill("Ada Admin");
    await page.getByLabel("Email").fill("ada@example.com");
    await page.getByLabel("Password").fill("correct horse battery");
    await page.getByRole("button", { name: "Create administrator" }).click();
    await expect(page.getByRole("navigation", { name: "Spaces" })).toContainText("General");

    const ask = () => page.evaluate(async () => {
      const r = await fetch("/api/tour/sample", { method: "POST", headers: { "X-Alephgrid-CSRF": "1" } });
      return r.json();
    });
    const first = await ask();
    expect(first.self_approval).toBe(true);
    expect(first.space_name).toBe("Sample space of Ada Admin");
    expect(first.state).toBe("pending");
    // A second sample reuses the same space.
    const second = await ask();
    expect(second.space).toBe(first.space);

    await page.goto(`${accounts.url}${first.review_path}`);
    await expect(page.getByText("proposed by Sample agent", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Approve…" }).click();
    await page.getByRole("dialog", { name: "Sign off this change" }).getByRole("button", { name: "Sign and apply" }).click();
    await expect(page.getByRole("region", { name: "Receipt" })).toContainText("signed by Ada Admin");

    // Self-approval is allowed in that space only.
    const spaces = await page.evaluate(async () => (await (await fetch("/api/spaces")).json()) as { id: string; name: string; role: string }[]);
    expect(spaces.map((s) => [s.name, s.role]).sort()).toEqual([["General", "owner"], ["Sample space of Ada Admin", "owner"]]);
  });
});
