// Small things that went wrong in everyday work: find and replace in a selection, the Undo of a
// message, Filter in ordinary cells, protection, refusals at a cell, quick sorts, dark colours.

import { expect, test, type Page } from "@playwright/test";
import { Server, choose, goToCell, menuCommand, menuItem } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
const connected: { close(): void }[] = [];
test.afterEach(() => { for (const ws of connected.splice(0)) ws.close(); });

async function setUp(page: Page, rows: string[][], before?: (ws: Awaited<ReturnType<Server["connect"]>>) => Promise<void>) {
  const wb = await server.createWorkbook("Last fixes"), ws = await server.connect(wb);
  connected.push(ws);
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_set", { sheet: 0, inputs: rows.flatMap((line, row) => line.map((value, column) => ({ row, column, value })).filter((i) => i.value)) });
  await before?.(ws);
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^S/ }).click();
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  const column = async (c: number, r0: number, n: number) => {
    const block = await ws.call("sheet_fetch", { sheet: 0, row_start: r0, row_count: n, column_count: c + 1 });
    return Array.from({ length: n }, (_, r) => String(block.rows?.[r]?.[c]?.[0] ?? ""));
  };
  return { ws, column };
}
const shot = async (page: Page, name: string) => { if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` }); };

test.describe("find and replace in a selection", () => {
  const rows = [["East", "East"], ["West", "East"], ["East", "West"], ["East", "East"], ["North", "East"], ["East", "East"]];

  test("Replace all leaves a match outside the selection as it is", async ({ page }) => {
    const { column } = await setUp(page, rows);
    await goToCell(page, "B2:B4");
    await page.keyboard.press("ControlOrMeta+Shift+h");
    const bar = page.locator(".find-bar");
    await bar.getByRole("searchbox", { name: "Find" }).fill("East");
    await bar.getByRole("textbox", { name: "Replace with" }).fill("South");
    await expect(bar.getByRole("status")).toHaveText("2 matches");
    await bar.getByRole("button", { name: "Preview" }).click();
    await expect(bar).toContainText("2 cells will change");
    await shot(page, "find-scope");
    await bar.getByRole("button", { name: "Replace all" }).click();
    await expect.poll(() => column(1, 0, 6)).toEqual(["East", "South", "West", "South", "East", "East"]);
    expect(await column(0, 0, 6)).toEqual(["East", "West", "East", "East", "North", "East"]);
  });

  test("a count of what will change names the matches that stay, and Replace says which cell it left", async ({ page }) => {
    const { column } = await setUp(page, [["12"], ["=A1+0"], ["x12"]]);
    await page.keyboard.press("ControlOrMeta+Shift+h");
    const bar = page.locator(".find-bar");
    await bar.getByRole("searchbox", { name: "Find" }).fill("12");
    await bar.getByRole("textbox", { name: "Replace with" }).fill("13");
    await goToCell(page, "A2");
    await bar.getByRole("button", { name: "Preview" }).click();
    await expect(bar.getByRole("status")).toHaveText("2 of 3 matches will change");
    await goToCell(page, "A2");
    await bar.getByRole("button", { name: "Replace", exact: true }).click();
    await expect(page.locator(".toast")).toContainText("A2 was left as it is: it holds a formula.");
    await expect(page.locator(".cell-ref")).toHaveText("A3");
    expect(await column(0, 0, 3)).toEqual(["12", "12", "x12"]);
    await bar.getByRole("button", { name: "Replace all" }).click();
    await expect(page.getByText("Replaced 2 cells; 1 match was left as it is.")).toBeVisible();
    await expect.poll(() => column(0, 0, 3)).toEqual(["13", "13", "x13"]);
  });

  test("Replace asks the server for one cell, and says so when that cell stays as it is", async ({ page }) => {
    const asked: Record<string, unknown>[] = [];
    let none = false;
    await page.routeWebSocket(/\/ws\//, (client) => {
      const srv = client.connectToServer();
      client.onMessage((m) => {
        const call = JSON.parse(String(m));
        if (call.op === "sheet_replace") {
          asked.push(call);
          // As a server answers that finds no date for the new text.
          if (none) { call.search.text = "nowhere to be found"; srv.send(JSON.stringify(call)); return; }
        }
        srv.send(m);
      });
      srv.onMessage((m) => client.send(m));
    });
    const { column } = await setUp(page, [["a1"], ["b1"], ["c1"]]);
    await page.keyboard.press("ControlOrMeta+Shift+h");
    const bar = page.locator(".find-bar"), one = bar.getByRole("button", { name: "Replace", exact: true });
    await bar.getByRole("searchbox", { name: "Find" }).fill("1");
    await bar.getByRole("textbox", { name: "Replace with" }).fill("2");
    await goToCell(page, "A1");
    await one.click();
    await expect.poll(() => column(0, 0, 3)).toEqual(["a2", "b1", "c1"]);
    expect(asked.map((x) => x.area)).toEqual([{ row: 0, column: 0, rows: 1, columns: 1 }]);
    await expect(page.locator(".cell-ref")).toHaveText("A2");
    none = true;
    await one.click();
    await expect(page.locator(".toast")).toContainText("A2 was left as it is: the new text does not fit what the cell holds.");
    await expect(page.locator(".cell-ref")).toHaveText("A3");
    expect(await column(0, 0, 3)).toEqual(["a2", "b1", "c1"]);
  });

  test("Replace in a date gives the date that is shown then, or leaves the cell and says so", async ({ page }) => {
    const { ws, column } = await setUp(page, [["2027-01-04", "=TEXT(A1,\"yyyy-mm-dd\")"], ["2027-02-04", "=TEXT(A2,\"yyyy-mm-dd\")"]], async (ws) => {
      await ws.call("sheet_style", { sheet: 0, area: { row: 0, column: 0, rows: 2, columns: 1 }, style: { num_fmt: "d/m/yy" } });
    });
    await page.keyboard.press("ControlOrMeta+Shift+h");
    const bar = page.locator(".find-bar"), one = bar.getByRole("button", { name: "Replace", exact: true });
    await bar.getByRole("searchbox", { name: "Find" }).fill("4/");
    await bar.getByRole("textbox", { name: "Replace with" }).fill("5/");
    await goToCell(page, "A1");
    await one.click();
    await expect.poll(() => column(0, 0, 2)).toEqual(["5/1/27", "4/2/27"]);
    await expect.poll(() => column(1, 0, 2)).toEqual(["2027-01-05", "2027-02-04"]);
    // The 30th of February is no date.
    await bar.getByRole("textbox", { name: "Replace with" }).fill("30/");
    await goToCell(page, "A2");
    await one.click();
    await expect(page.locator(".toast")).toContainText("A2 was left as it is: the new text does not fit what the cell holds.");
    expect(await column(0, 0, 2)).toEqual(["5/1/27", "4/2/27"]);
    // Of two dates, one can be shown.
    await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "2027-01-04" }] });
    await bar.getByRole("button", { name: "Preview" }).click();
    await expect(bar.getByRole("status")).toHaveText("1 of 2 matches will change");
    await bar.getByRole("button", { name: "Replace all" }).click();
    await expect(page.getByText("Replaced 1 cell; 1 match was left as it is.")).toBeVisible();
    await expect.poll(() => column(1, 0, 2)).toEqual(["2027-01-30", "2027-02-04"]);
  });

  test("the steps and Replace stay in the selection, and the whole sheet is one choice away", async ({ page }) => {
    const { column } = await setUp(page, rows);
    await goToCell(page, "A2:A4");
    await page.keyboard.press("ControlOrMeta+Shift+h");
    const bar = page.locator(".find-bar"), at = page.locator(".cell-ref"), scope = bar.getByRole("combobox", { name: "Search in" });
    await expect(scope).toHaveText("Selection (A2:A4)");
    await bar.getByRole("searchbox", { name: "Find" }).fill("East");
    await expect(at).toHaveText("A3");
    await bar.getByRole("button", { name: "Next match" }).click();
    await expect(at).toHaveText("A4");
    await bar.getByRole("button", { name: "Next match" }).click();
    await expect(at).toHaveText("A3");
    await bar.getByRole("textbox", { name: "Replace with" }).fill("South");
    await bar.getByRole("button", { name: "Replace", exact: true }).click();
    await expect.poll(() => column(0, 0, 6)).toEqual(["East", "West", "South", "East", "North", "East"]);
    // The scope is still the selection the bar opened with, not the cell gone to.
    await expect(scope).toHaveText("Selection (A2:A4)");
    await expect(bar.getByRole("status")).toHaveText("1 replaced. 1 match");
    await choose(scope, "This sheet");
    await expect(bar.getByRole("status")).toHaveText("8 matches");
    await bar.getByRole("button", { name: "Preview" }).click();
    await expect(bar).toContainText("8 cells will change");
    // One cell selected: there is nothing to choose.
    await bar.getByRole("button", { name: "Close find" }).click();
    await goToCell(page, "A1");
    await page.keyboard.press("ControlOrMeta+f");
    await expect(bar).toBeVisible();
    await expect(scope).toBeHidden();
  });
});

test.describe("the Undo of a message", () => {
  const names = [["Ada Lovelace", "Ada"], ["Alan Turing"], ["Grace Hopper"]];
  const fill = async (page: Page) => {
    await goToCell(page, "B2");
    await page.keyboard.press("Control+e");
    await page.getByRole("dialog", { name: "Flash fill" }).getByRole("button", { name: "Fill" }).click();
    return page.locator(".toast", { hasText: "2 cells filled" });
  };

  test("takes back what the message says, not a later change", async ({ page }) => {
    const { column } = await setUp(page, names);
    const said = await fill(page);
    await expect(said).toBeVisible();
    await goToCell(page, "D1");
    await page.keyboard.type("5");
    await page.keyboard.press("Enter");
    await expect.poll(() => column(3, 0, 1)).toEqual(["5"]);
    await said.getByRole("button", { name: "Undo" }).click();
    await expect.poll(() => column(1, 0, 3)).toEqual(["Ada", "", ""]);
    expect(await column(3, 0, 1)).toEqual(["5"]);
  });

  test("goes away once the change is undone", async ({ page }) => {
    const { column } = await setUp(page, names);
    const said = await fill(page);
    await expect(said.getByRole("button", { name: "Undo" })).toBeVisible();
    await page.locator(".grid-host").focus();
    await page.keyboard.press("ControlOrMeta+z");
    await expect.poll(() => column(1, 0, 3)).toEqual(["Ada", "", ""]);
    await expect(said.getByRole("button", { name: "Undo" })).toHaveCount(0, { timeout: 3000 });
  });
});

test("Filter works in ordinary cells from the toolbar, the menu and the keyboard", async ({ page }) => {
  const { ws } = await setUp(page, [["Region", "Amount"], ["East", "1"], ["West", "2"], ["East", "3"]]);
  await goToCell(page, "A2");
  const popup = page.getByRole("dialog", { name: /Filter/ });
  await page.getByRole("toolbar").getByRole("button", { name: "Filter", exact: true }).click();
  await expect(popup).toBeVisible();
  await expect(popup).toContainText("West");
  await shot(page, "filter-cells");
  await page.keyboard.press("Escape");
  await expect(popup).toBeHidden();
  await menuCommand(page, "Data", /^Filter…/);
  await expect(popup).toBeVisible();
  await popup.getByRole("checkbox", { name: /West/ }).uncheck();
  await popup.getByRole("button", { name: /^Apply|^Filter/ }).click();
  await expect(popup).toBeHidden();
  const hidden = async () => ((await ws.call("sheet_layout", { sheet: 0 })).rows as { index: number; hidden: boolean }[]).filter((r) => r.hidden).map((r) => r.index);
  await expect.poll(hidden).toEqual([2]);
  // The key takes the filter off, and with none on it opens the filter of the column.
  await page.locator(".grid-host").focus();
  await expect(async () => {
    await page.keyboard.press("ControlOrMeta+Shift+l");
    await expect.poll(hidden, { timeout: 1500 }).toEqual([]);
  }).toPass();
  await expect(popup).toBeHidden();
  // The page hears that the filter is off a moment after the server took it off.
  await expect(async () => {
    await page.keyboard.press("ControlOrMeta+Shift+l");
    await expect(popup).toBeVisible({ timeout: 1500 });
  }).toPass();
});

test("flash fill with nothing to go by gives a hint, not an error", async ({ page }) => {
  await setUp(page, [["Ada Lovelace"], ["Alan Turing"]]);
  await goToCell(page, "B1");
  await page.keyboard.press("Control+e");
  await expect(page.locator(".toast-info", { hasText: "Type one or two results in this column first." })).toBeVisible();
  await expect(page.locator(".toast-error")).toHaveCount(0);
});

test("protecting a sheet: a written range counts and says so, the selection only when it is added", async ({ page }) => {
  const { ws } = await setUp(page, [["1"], ["2"], ["3"]]);
  await goToCell(page, "A2:A3");
  await menuCommand(page, "Sheet", "Protect sheet…");
  const dialog = page.getByRole("dialog", { name: /^Protect/ }), range = dialog.getByLabel("Range").first();
  // Nothing in the field looks chosen while it is not.
  await expect(range).toHaveValue("");
  await expect(dialog.getByRole("button", { name: "Add A2:A3" })).toBeVisible();
  await range.fill("b2:b3");
  await expect(dialog.getByText("B2:B3 will stay open for typing.")).toBeVisible();
  await shot(page, "protect-range");
  await dialog.getByRole("button", { name: "Protect sheet" }).click();
  await expect(dialog).toBeHidden();
  await expect.poll(async () => (await ws.call("sheet_locks"))[0]?.locks.open).toEqual([{ row: 1, column: 1, rows: 2, columns: 1 }]);
});

test("a result of a data table refuses typing with a card that says how to clear it", async ({ page }) => {
  await setUp(page, [["2", "3", "=A1*B1"], [], ["=C1", "10", "20"], ["1"], ["4"]], async (ws) => {
    await ws.call("sheet_data_table_set", { sheet: 0, table: { area: { row: 2, column: 0, rows: 3, columns: 3 }, row_input: { row: 0, column: 0 }, column_input: { row: 0, column: 1 } } });
  });
  await goToCell(page, "B4");
  // The person sees the result: the page does not ask before it sends what they type.
  await expect(page.locator(".grid-host [role=gridcell][aria-selected=true]")).toHaveAttribute("aria-label", /^B4: (?!loading)/);
  await page.keyboard.type("7");
  await page.keyboard.press("Enter");
  const card = page.locator(".lock-popover");
  await expect(card).toContainText("This cell is a result of a data table");
  await expect(page.locator(".toast-error")).toHaveCount(0);
  await shot(page, "data-table-card");
  await card.getByRole("button", { name: "Select all results" }).click();
  await expect(page.locator(".cell-ref")).toHaveText(/B4/);
});

test("a quick sort with one cell selected sorts the rows around it", async ({ page }) => {
  const { column } = await setUp(page, [["Name", "Amount"], ["c", "30"], ["a", "10"], ["b", "20"]]);
  await goToCell(page, "B3");
  await page.getByRole("toolbar").getByRole("button", { name: "Sort", exact: true }).click();
  await shot(page, "quick-sort");
  await page.getByRole("menuitem", { name: "Sort by Amount, Z to A" }).click();
  await expect.poll(() => column(1, 0, 4)).toEqual(["Amount", "30", "20", "10"]);
  expect(await column(0, 0, 4)).toEqual(["Name", "c", "b", "a"]);
});

test("a light colour of a rule keeps its hue on the dark sheet", async ({ page }) => {
  const light = { red: "#FBDDD9", green: "#D5EFE4", blue: "#DCE8FD" };
  await page.addInitScript(() => localStorage.setItem("alephgrid-theme", "dark"));
  await setUp(page, [["10"], ["10"], ["10"]], async (ws) => {
    await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: Object.values(light).map((color, row) => ({ area: { row, column: 0, rows: 1, columns: 1 }, condition: "greater", value: "5", color })), validations: [] } });
  });
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await goToCell(page, "D8");
  await shot(page, "rules-dark");
  const strongest = (row: number) => page.evaluate((r) => {
    const c = document.querySelector<HTMLCanvasElement>(".grid-canvas")!, k = c.width / c.getBoundingClientRect().width;
    const [red, green, blue] = c.getContext("2d")!.getImageData(Math.round(57 * k), Math.round((24 + 24 * r + 5) * k), 1, 1).data;
    const most = Math.max(red, green, blue), least = Math.min(red, green, blue);
    return most - least < 24 ? "gray" : most === red ? "red" : most === green ? "green" : "blue";
  }, row);
  await expect.poll(async () => [await strongest(0), await strongest(1), await strongest(2)]).toEqual(["red", "green", "blue"]);
});

test("the card about a function and the line about the cell being edited do not cover each other", async ({ page }) => {
  const { ws } = await setUp(page, [["1"], ["2"]]);
  await ws.call("sheet_create", { name: "Other" });
  await goToCell(page, "C1");
  await page.keyboard.type("=SUM(");
  await page.getByRole("tab", { name: /^Other/ }).click();
  const line = page.getByText("Click cells to put them in the formula.", { exact: false }), card = page.getByRole("region", { name: "Function suggestions" });
  await expect(line).toBeVisible();
  await expect(card).toBeVisible();
  const [above, below] = [await card.boundingBox(), await line.boundingBox()];
  expect(below!.y).toBeGreaterThanOrEqual(above!.y + above!.height - 1);
});

test("the message of a cell stays clear of the panel on the right", async ({ page }) => {
  await setUp(page, [["1"]], async (ws) => {
    await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [], validations: [{ area: { row: 0, column: 6, rows: 1, columns: 3 }, kind: "whole", min: 1, max: 5, prompt: "A whole number from 1 to 5, as in the plan for this quarter", prompt_title: "Amount" }] } });
  });
  await menuCommand(page, "Format", /^Conditional formatting…/);
  const panel = page.locator(".right-panel");
  await expect(panel).toBeVisible();
  await goToCell(page, "H1");
  const card = page.locator(".cell-card[role=status]");
  await expect(card).toContainText("A whole number from 1 to 5");
  const [left, right] = [await card.boundingBox(), await panel.boundingBox()];
  expect(left!.x + left!.width).toBeLessThanOrEqual(right!.x);
});

test("a total says which total it is, in a narrow column too", async ({ page }) => {
  const wb = await server.createWorkbook("Totals"), ws = await server.connect(wb);
  connected.push(ws);
  await ws.call("create_table_from_query", { name: "orders", sql: "SELECT i AS id, 'north' AS region, (i * 1000003)::DOUBLE AS amount FROM range(1, 31) r(i)" });
  await ws.call("sheet_resize", { sheet: 0, axis: "columns", start: 2, count: 1, size: 100 });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /orders/ }).click();
  await page.locator(".table-chip").click();
  await (await menuItem(page, "Total row")).click();
  const total = page.getByRole("button", { name: /^Sum .*, total of amount$/ });
  await expect(total).toBeVisible();
  await shot(page, "total-word");
  // The word stands in the button, or in the empty place before it.
  const shown = await page.evaluate(() => [...document.querySelectorAll<HTMLElement>("[data-next]")].map((n) => n.dataset.next).concat([...document.querySelectorAll<HTMLElement>(".totals-kind")].filter((n) => {
    const own = n.getBoundingClientRect(), box = n.closest("button")!.getBoundingClientRect();
    return own.width > 0 && n.scrollWidth <= n.offsetWidth && own.left >= box.left - 1 && own.right <= box.right + 1;
  }).map((n) => n.textContent!)));
  expect(shown).toContain("Sum");
});

const ADMIN = { email: "admin@example.com", password: "correct horse battery" };
const team = new Server(["--auth", "accounts"], { ALEPHGRID_BOOTSTRAP_EMAIL: ADMIN.email, ALEPHGRID_BOOTSTRAP_PASSWORD: ADMIN.password });
test.afterAll(async () => team.dispose());

test("Unprotect sheet says who can do it to a person who cannot", async ({ page, browser }) => {
  await team.start();
  await page.goto(`${team.url}/login`);
  const json = async (path: string, method = "GET", body?: unknown) => page.evaluate(async ({ path, method, body }) => {
    const r = await fetch(path, { method, headers: { "Content-Type": "application/json", "X-Alephgrid-CSRF": "1" }, body: body === undefined ? undefined : JSON.stringify(body) });
    if (!r.ok) throw new Error(`${path}: ${r.status} ${await r.text()}`);
    return r.status === 204 ? null : r.json();
  }, { path, method, body });
  await json("/api/auth/login", "POST", ADMIN);
  const me = await json("/api/me"), general = (await json("/api/spaces")).find((s: { name: string }) => s.name === "General").id;
  const workbook = (await json("/api/workbooks", "POST", { name: "Plan", space: general })).id;
  const { code } = await json(`/api/orgs/${me.orgs[0].org.id}/invites`, "POST", { email: "eve@example.com", org_role: "member", space: general, space_role: "editor", days: 7 });
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await page.goto(`${team.url}/w/${workbook}`);
  await page.getByRole("button", { name: "New sheet", exact: true }).click();
  await page.getByRole("menuitem", { name: /New sheet/ }).click();
  await expect(page.getByRole("grid", { name: /Sheet/ })).toBeVisible();
  await menuCommand(page, "Sheet", "Protect sheet…");
  const dialog = page.getByRole("dialog", { name: /^Protect/ });
  await dialog.getByRole("button", { name: "Protect sheet" }).click();
  await expect(dialog).toBeHidden();

  const eve = await (await browser.newContext()).newPage();
  await eve.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await eve.goto(`${team.url}/login`);
  await eve.evaluate(async (code) => {
    const r = await fetch("/api/invites/accept", { method: "POST", headers: { "Content-Type": "application/json", "X-Alephgrid-CSRF": "1" }, body: JSON.stringify({ code, name: "Eve", password: "a long enough password" }) });
    if (!r.ok) throw new Error(await r.text());
  }, code);
  await eve.goto(`${team.url}/w/${workbook}`);
  await eve.getByRole("tab", { name: /Sheet/ }).click();
  await eve.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "Sheet", exact: true }).click();
  const item = await menuItem(eve, /^Unprotect sheet/);
  await expect(item).toHaveAttribute("aria-disabled", "true");
  await expect(item).toHaveAttribute("title", "Only an owner can unprotect it");
  await eve.context().close();
});
