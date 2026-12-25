// The menus' second level, the command search's familiar words, where the focus goes when a menu
// opens a panel, and the colours the app offers and draws with.

import { expect, test, type Page } from "@playwright/test";
import { CommandRegistry, commandRank } from "../src/commands";
import { SWATCHES, colorName } from "../src/shell/dropdown";
import { workbookCommands, type WorkbookActions } from "../src/workbookcommands";
import { Server, goToCell, menuCommand, menuItem, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());
let connected: WsClient | null = null;
test.afterEach(() => { connected?.close(); connected = null; });

async function open(page: Page, name: string): Promise<WsClient> {
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  const wb = await server.createWorkbook(name), ws = connected = await server.connect(wb);
  await ws.call("sheet_create", { name: "Plan" });
  const rows = [["Month", "Sales"], ["Jan", "10"], ["Feb", "30"], ["Mar", "20"]];
  await ws.call("sheet_set", { sheet: 0, inputs: rows.flatMap((r, i) => r.map((value, j) => ({ row: i, column: j, value }))) });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("tab", { name: "Plan" })).toBeVisible();
  await goToCell(page, "A2");
  return ws;
}
const openMenu = (page: Page, name: string) => page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name, exact: true }).click();

test("a submenu opens and closes with the keys, and says what it is", async ({ page }) => {
  await open(page, "Submenus");
  await openMenu(page, "View");
  const view = page.getByRole("menu", { name: "View", exact: true }), zoom = view.getByRole("menuitem", { name: "Zoom" });
  await expect(zoom).toBeFocused();
  await expect(zoom).toHaveAttribute("aria-haspopup", "menu");
  await expect(zoom).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("ArrowRight");
  const side = page.getByRole("menu", { name: "Zoom", exact: true });
  await expect(zoom).toHaveAttribute("aria-expanded", "true");
  await expect(side.getByRole("menuitem").first()).toBeFocused();
  // Typing goes to the item that starts with it, in the submenu too.
  await page.keyboard.type("actual");
  await expect(side.locator(".menu-item").filter({ hasText: "Actual size" })).toBeFocused();
  // Left and Escape go back one level; Escape again closes the menu and gives the focus back.
  await page.keyboard.press("ArrowLeft");
  await expect(side).toHaveCount(0);
  await expect(zoom).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(side).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(side).toHaveCount(0);
  await expect(view).toBeVisible();
  await expect(zoom).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "View", exact: true })).toBeFocused();
});

test("a submenu opens under a resting pointer, and at the left when the right has no room", async ({ page }) => {
  await open(page, "Room");
  await openMenu(page, "Insert");
  const menu = page.getByRole("menu", { name: "Insert", exact: true }), side = page.getByRole("menu", { name: "Shape", exact: true });
  await menu.getByRole("menuitem", { name: "Shape" }).hover();
  await expect(side).toBeVisible();
  const right = [(await menu.boundingBox())!, (await side.boundingBox())!];
  expect(right[1].x).toBeGreaterThan(right[0].x + right[0].width / 2);
  await side.getByRole("menuitem", { name: "Ellipse" }).hover();
  await page.waitForTimeout(500);
  await expect(side).toBeVisible();
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  // The cell menu at the right edge of the window.
  const grid = (await page.locator(".grid-scroller").boundingBox())!;
  await page.mouse.click(grid.x + grid.width - 30, grid.y + 60, { button: "right" });
  const cell = page.getByRole("menu", { name: "Cell actions" });
  await cell.getByRole("menuitem", { name: /^Insert/ }).first().hover();
  const more = page.locator(".menu-side");
  await expect(more).toBeVisible();
  const left = [(await cell.boundingBox())!, (await more.boundingBox())!];
  expect(left[1].x + left[1].width).toBeLessThan(left[0].x + left[0].width / 2);
  expect(left[1].x).toBeGreaterThanOrEqual(0);
});

test("a panel opened from a menu takes the focus", async ({ page }) => {
  const ws = await open(page, "Focus");
  for (const [menu, item, panel] of [["Formulas", /^Watch cells/, "Watch cells"], ["Formulas", /^Possible mistakes/, "Possible mistakes"], ["Formulas", /^Trace cells/, "Trace cells"], ["Format", /^Conditional formatting…/, "Conditional formatting"], ["Data", /^Data validation…/, "Data validation"]] as const) {
    await menuCommand(page, menu, item);
    // Its first control, or the panel itself when it only says something.
    await expect.poll(() => page.evaluate(() => document.activeElement?.closest(".right-panel")?.getAttribute("aria-label")), { message: panel }).toBe(panel);
  }
  // A new pivot table starts at its fields.
  await ws.call("create_table_from_query", { name: "wide", sql: `SELECT ${Array.from({ length: 10 }, (_, i) => `${i} AS c${i}`).join(", ")}` });
  await page.getByRole("tab", { name: "wide" }).click();
  await goToCell(page, "A2");
  await menuCommand(page, "Insert", /^Pivot table…/);
  await page.getByRole("dialog").getByRole("button", { name: "Insert", exact: true }).click();
  await expect(page.locator('[data-panel="pivot"]').getByPlaceholder("Find a field").or(page.locator('[data-panel="pivot"]').getByLabel("Find a field")).first()).toBeFocused();
});

test("command search finds a command by the word people know it by", async ({ page }) => {
  await open(page, "Words");
  const finds: [string, RegExp][] = [
    ["freeze", /^Freeze/], ["merge", /^Merge/], ["wrap", /^Wrap text/], ["comment", /^Comment…/], ["share", /^Share/], ["export", /^Export/], ["download", /^Export/],
    ["dropdown", /^Data validation…/], ["conditional formatting", /^Conditional formatting…/], ["pivot", /^Pivot table…/], ["protect", /^Protect sheet…/], ["hyperlink", /^Link…/],
    ["strikethrough", /^Strikethrough/], ["replace", /^Find and replace…/], ["remove duplicates", /^Remove duplicates…/], ["text to columns", /^Split text to columns…/],
    ["print", /^Print…/], ["page break", /^Page break/], ["zoom", /^Zoom/], ["bold", /^Bold/],
  ];
  await page.keyboard.press("ControlOrMeta+Shift+k");
  const palette = page.getByRole("dialog", { name: /command/i }), box = palette.getByRole("combobox");
  for (const [typed, want] of finds) {
    await box.fill(typed);
    // Among the first four, and never by showing the hidden word.
    await expect.poll(async () => (await palette.getByRole("option").allTextContents()).slice(0, 4).some((t) => want.test(t.trim())), { message: typed, timeout: 5_000 }).toBe(true);
  }
  await box.fill("zzzz");
  await expect(palette).toContainText("No command, sheet or table matches “zzzz”.");
});

test("hidden words rank below names", () => {
  const noop = () => {};
  const registry = new CommandRegistry();
  registry.register(...workbookCommands({ isSheet: () => true, allowSql: () => true, undo: noop, redo: noop, copy: noop, cut: noop, pasteSpecial: noop, fill: noop,
    selectAll: noop, selectEntire: noop, goTo: noop, names: noop, formulaHelp: noop, sql: noop, palette: noop, shortcuts: noop, tour: noop } as WorkbookActions));
  const link = { label: "Link…", group: "Insert", words: "hyperlink, url" }, hyper = { label: "Hyperlink colors", group: "Format" };
  expect(commandRank(hyper, "hyper")!).toBeLessThan(commandRank(link, "hyper")!);
  expect(commandRank(link, "merge")).toBeNull();
  // A verb or a question around the thing does not hide it; alone it finds nothing.
  expect(commandRank({ label: "SQL workspace", group: "Workbook" }, "Open SQL")).not.toBeNull();
  expect(commandRank(link, "how to add a url")).toBeNull();
  expect(commandRank(link, "how to hyperlink")).not.toBeNull();
  expect(commandRank(link, "open")).toBeNull();
});

test("no purple or pink is offered, and the names of colours are plain words", async ({ page }) => {
  expect(SWATCHES.map(([name]) => name).filter((n) => /purple|pink|violet|magenta|orange/i.test(n))).toEqual([]);
  // By the colour itself, not only by its name.
  expect(SWATCHES.map(([, c]) => { const [r, g, b] = [1, 3, 5].map((i) => parseInt(c.slice(i, i + 2), 16)); return r > g + 25 && b > g + 25 ? c : null; }).filter(Boolean)).toEqual([]);
  expect(SWATCHES.length % 6).toBe(0);
  expect(colorName("#7C3AED")).toBe("Purple");
  const ws = await open(page, "Colors");
  // The tab's colour is picked too, not typed as a code.
  await page.getByRole("tab", { name: "Plan" }).click({ button: "right" });
  await (await menuItem(page, "Tab color…")).click();
  const picker = page.getByRole("dialog", { name: "Tab color of Plan" });
  await expect(picker.getByRole("button", { name: /purple|pink/i })).toHaveCount(0);
  await picker.getByRole("button", { name: "Teal", exact: true }).click();
  await expect.poll(async () => (await ws.call<{ color?: string }[]>("sheets"))[0].color).toBe("#0E7490");
});

for (const theme of ["light", "dark"] as const) {
  test(`the readout of a chart has its series' colours (${theme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: theme });
    const ws = await open(page, `Readout ${theme}`);
    const series = Array.from({ length: 4 }, (_, i) => [`S${i}`, 5 + i, 6 + i]);
    const rows = [["", ...series.map((s) => s[0])], ["Jan", ...series.map((s) => s[1])], ["Feb", ...series.map((s) => s[2])]];
    await ws.call("sheet_set", { sheet: 0, inputs: rows.flatMap((r, i) => r.map((value, j) => ({ row: 10 + i, column: j, value: String(value) }))) });
    await ws.call("set_sheet_charts", { sheet: 0, charts: [{ chart: "c", kind: "column", title: "", data: { row: 10, column: 0, rows: 3, columns: 5 }, row: 0, column: 3, width: 480, height: 300 }] });
    const box = page.locator(".sheet-chart"), bars = box.locator("svg rect[class*=chart-c]");
    await expect(bars.first()).toBeVisible();
    const at = (await box.boundingBox())!;
    await page.mouse.move(at.x + at.width / 3, at.y + at.height / 2);
    const tip = page.locator(".chart-tip-row i[class*=chart-c]");
    await expect(tip).toHaveCount(4);
    const drawn = await tip.evaluateAll((is) => is.map((i) => {
      const n = /chart-c\d+/.exec(i.className)![0], bar = document.querySelector(`.sheet-chart svg rect.${n}`)!;
      return [getComputedStyle(i).backgroundColor, getComputedStyle(bar).fill];
    }));
    for (const [readout, bar] of drawn) expect(readout).toBe(bar);
    expect(new Set(drawn.map(([c]) => c)).size).toBe(4);
  });
}
