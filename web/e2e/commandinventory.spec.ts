// U.T05: the command-by-command check against the inventory in DESIGN.md (workbook layout).
// Every visible menu and toolbar command either works (opens its surface, downloads, asks for
// a file) or is disabled with its reason; opening and closing the tools leaves the persisted
// workbook unchanged; formats, merges and freezes apply, undo and survive a reload; range
// statistics use the cells' values, not their display; locale and time zone do not change
// explicit formats.

import { expect, test, type Locator, type Page } from "@playwright/test";
import { Server, menuCommand, menuItem, type WsClient, moreTool } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
});

/** Everything a person could have saved in the workbook, read through the server. */
async function persisted(ws: WsClient): Promise<unknown> {
  const sheets = await ws.call<{ index: number; name: string; rows: number; columns: number; frozen_columns?: number; frozen_rows?: number; color?: string }[]>("sheets");
  const perSheet = [];
  for (const s of sheets) {
    perSheet.push({
      sheet: [s.name, s.rows, s.columns, s.frozen_columns ?? 0, s.frozen_rows ?? 0, s.color ?? null],
      charts: await ws.call("sheet_charts", { sheet: s.index }),
      rules: await ws.call("sheet_rules", { sheet: s.index }),
      comments: await ws.call("comments", { sheet: s.index }),
      cells: await ws.call("sheet_fetch", { sheet: s.index, row_start: 0, row_count: 10, column_count: 5 }),
    });
  }
  const tables = await ws.call<{ name: string; row_count: number; column_count: number }[]>("tables");
  const perTable = [];
  for (const t of tables) {
    perTable.push({
      table: [t.name, t.row_count, t.column_count],
      presentation: await ws.call("presentation", { table: t.name }),
      validations: await ws.call("validations", { table: t.name }),
      views: await ws.call("saved_views", { table: t.name }),
    });
  }
  return {
    perSheet, perTable,
    names: await ws.call("sheet_names"),
    hidden: await ws.call("hidden_sheets"),
    queries: await ws.call("saved_queries"),
    analyses: await ws.call("analyses", {}),
    dashboards: await ws.call("dashboards", {}),
    functions: await ws.call("functions", {}),
  };
}

type Outcome = "dialog" | "menu" | "find" | "analyze" | "functions" | "sql" | "summarize" | "download" | "file" | "toast" | "explorer" | "theme" | "rules" | "trace" | "audit" | "window" | "zoom";

/** The panels that audit formulas. */
const AUDIT = /^(Evaluate formula|Watch cells|Possible mistakes|Go to special)$/;

/** Run `act` and report what it visibly did. */
async function outcome(page: Page, act: () => Promise<void>): Promise<Outcome | "nothing"> {
  const download = page.waitForEvent("download", { timeout: 4_000 }).then(() => "download" as const).catch(() => null);
  const chooser = page.waitForEvent("filechooser", { timeout: 4_000 }).then(() => "file" as const).catch(() => null);
  const popup = page.waitForEvent("popup", { timeout: 4_000 }).then(async (w) => { await w.close(); return "window" as const; }).catch(() => null);
  const explorerBefore = await page.getByRole("navigation", { name: "Workbook explorer" }).isVisible().catch(() => false);
  // The appearance button names the chosen theme (System may look the same as Light).
  const theme = () => page.getByRole("button", { name: /^Appearance:/ }).first().getAttribute("aria-label");
  const themeBefore = await theme();
  const zoom = () => page.getByRole("button", { name: /^Zoom/ }).last().textContent();
  const zoomBefore = await zoom();
  const toastsBefore = await page.locator(".toast").count();
  await act();
  const seen = async (): Promise<Outcome | null> => {
    if (await page.getByRole("dialog").or(page.getByRole("alertdialog")).first().isVisible().catch(() => false)) return "dialog";
    if (await page.getByRole("menu").first().isVisible().catch(() => false)) return "menu";
    if (await page.getByRole("search").isVisible().catch(() => false)) return "find";
    if (await page.getByRole("complementary", { name: "Analyze" }).isVisible().catch(() => false)) return "analyze";
    if (await page.getByRole("complementary", { name: "Summarize" }).isVisible().catch(() => false)) return "summarize";
    if (await page.getByRole("complementary", { name: /^(Conditional formatting|Data validation|Lock cells)$/ }).isVisible().catch(() => false)) return "rules";
    if (await page.getByRole("complementary", { name: "Trace cells" }).isVisible().catch(() => false)) return "trace";
    if (await page.getByRole("complementary", { name: AUDIT }).isVisible().catch(() => false)) return "audit";
    if (await page.getByRole("button", { name: "Close custom functions" }).isVisible().catch(() => false)) return "functions";
    if (await page.getByRole("combobox", { name: "SQL query" }).isVisible().catch(() => false)) return "sql";
    if (await page.getByRole("navigation", { name: "Workbook explorer" }).isVisible().catch(() => false) !== explorerBefore) return "explorer";
    if (await theme() !== themeBefore) return "theme";
    return null;
  };
  // A toast alone counts only when nothing else (a download, a surface) follows it.
  const started = Date.now();
  for (;;) {
    const other = await Promise.race([download, chooser, popup, new Promise<null>((r) => setTimeout(() => r(null), 100))]);
    if (other) return other;
    const s = await seen();
    if (s) return s;
    if (Date.now() - started > 1_500 && await page.locator(".toast").count() > toastsBefore) return "toast";
    // The zoom itself, when no message says it.
    if (Date.now() - started > 1_500 && await zoom() !== zoomBefore) return "zoom";
    if (Date.now() - started > 4_000) return "nothing";
  }
}

/** Close whatever a command opened, the way a person would. */
async function closeAll(page: Page): Promise<void> {
  for (let i = 0; i < 4; i++) {
    const open = page.getByRole("dialog").or(page.getByRole("alertdialog")).or(page.getByRole("menu")).or(page.getByRole("search"));
    if (!(await open.first().isVisible().catch(() => false))) break;
    await page.keyboard.press("Escape");
    await page.waitForTimeout(50);
  }
  for (const name of ["Close Analyze", "Close Summarize", "Close Conditional formatting", "Close Data validation", "Close Lock cells", "Close Trace cells", "Close Evaluate formula", "Close Watch cells", "Close Possible mistakes", "Close Go to special", "Close custom functions", "Close SQL panel"]) {
    const b = page.getByRole("button", { name });
    if (await b.isVisible().catch(() => false)) await b.click();
  }
  await page.locator(".toast").evaluateAll((ts) => ts.forEach((t) => t.remove()));
}

/** The items of one open menu: label, disabled reason (or null). */
async function itemsOf(menu: Locator): Promise<{ label: string; reason: string | null; more: boolean }[]> {
  const out = [];
  for (const item of await menu.locator("[role=menuitem], [role=menuitemradio], [role=menuitemcheckbox]").all()) {
    const label = ((await item.getAttribute("aria-checked")) === "true" ? "✓ " : "") + (await item.locator("span").first().textContent())!.trim();
    const disabled = (await item.getAttribute("aria-disabled")) === "true" || await item.isDisabled();
    out.push({ label, reason: disabled ? ((await item.getAttribute("title")) ?? "").trim() : null, more: (await item.getAttribute("aria-haspopup")) === "menu" });
  }
  return out;
}

/** The menu bar's items, those of its submenus included. */
async function menuItems(page: Page, menu: string): Promise<{ label: string; reason: string | null; under?: string }[]> {
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: menu, exact: true }).click();
  const top = page.getByRole("menu", { name: menu, exact: true }), side = page.locator(".menu-side"), out = [];
  const items = await itemsOf(top);
  // A menu that has to be read through is a menu too long.
  expect(items.length, `${menu} has ${items.length} rows`).toBeLessThanOrEqual(20);
  for (const item of items) {
    if (!item.more || item.reason !== null) { out.push(item); continue; }
    await top.locator('[aria-haspopup="menu"]').filter({ has: page.getByText(item.label, { exact: true }) }).focus();
    await page.keyboard.press("ArrowRight");
    out.push(...(await itemsOf(side)).map((i) => ({ ...i, under: item.label })));
    await page.keyboard.press("ArrowLeft");
    await expect(side).toHaveCount(0);
  }
  await page.keyboard.press("Escape");
  return out;
}

/** Run the item of `menu` whose label is exactly `label`; `under` is the submenu it stands in. */
async function runItem(page: Page, menu: string, label: string, under?: string): Promise<void> {
  await page.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: menu, exact: true }).click();
  const named = (box: Locator, text: string) => box.locator("[role=menuitem], [role=menuitemradio], [role=menuitemcheckbox]").filter({ has: page.getByText(text.replace(/^✓ /, ""), { exact: true }) });
  const top = page.getByRole("menu", { name: menu, exact: true });
  if (under) await named(top, under).click();
  await named(under ? page.locator(".menu-side") : top, label).click();
}

const MENUS = ["File", "Edit", "View", "Insert", "Format", "Sheet", "Formulas", "Data", "Tools", "Help"];

// What each command that opens a tool does (by hand, from DESIGN.md). Commands that change
// the workbook on purpose are checked in the apply / undo / reload test below; "All workbooks"
// leaves the workbook and is covered by e2e/savestate.spec.ts.
const OPENS: Record<string, Outcome> = {
  "Get data…": "dialog", "Rename workbook…": "dialog", "Print…": "dialog",
  "Export CSV": "download", "Export CSV for Excel or Sheets": "download", "Export Parquet": "download", "Export Arrow": "download",
  "Export JSON lines": "download",
  // A workbook with tables gets its compatibility notes first (tables are not sheets in .xlsx).
  "Export Excel workbook (.xlsx), all sheets": "dialog", "Export OpenDocument (.ods), all sheets": "dialog",
  // Paste special opens its menu: it applies to cells copied here and to other apps' clipboard.
  "Paste special…": "menu", "Go to…": "dialog", "Find…": "find", "Find and replace…": "find",
  "Zoom in": "toast", "Zoom out": "toast", "Actual size (100%)": "toast", "Explorer": "explorer", "Saved views": "menu",
  "Light theme": "theme", "Dark theme": "theme", "System theme": "theme",
  "Table…": "dialog", "Named ranges…": "dialog", "Table from SQL query…": "sql",
  "Conditional formatting…": "rules", "Data validation…": "rules", "Lock cells…": "rules", "Protect sheet…": "dialog", "Protect workbook…": "dialog", "Save a version…": "dialog", "Versions": "dialog", "New from template…": "dialog", "Save as template…": "dialog", "Remove duplicates…": "dialog", "Split text to columns…": "dialog",
  "Column in the table…": "dialog", "Add column…": "dialog", "Column formats…": "dialog",
  "Slicer…": "dialog", "Format as table…": "dialog", "Convert to range…": "dialog",
  "Rename table…": "dialog", "Copy table as ordinary cells…": "dialog", "Delete table…": "dialog", "Connected tables": "dialog",
  "Trace cells": "trace", "Evaluate formula": "audit", "Watch cells": "audit", "Possible mistakes": "audit", "Go to special…": "audit", "Picture over the cells…": "file", "Picture in the cell…": "file", "Sparklines…": "dialog", "Link…": "dialog",
  "Note…": "dialog", "Comment…": "dialog", "Goal seek…": "dialog", "Subtotals…": "dialog", "Consolidate…": "dialog", "Advanced filter…": "dialog",
  "Insert cells…": "dialog", "Delete cells…": "dialog", "Pivot table…": "dialog", "Icon…": "dialog", "Symbol…": "dialog",
  "Format cells…": "dialog", "Cell styles…": "dialog", "Sort…": "dialog", "Calculation options…": "dialog", "Links to other workbooks…": "dialog",
  "Zoom to selection": "zoom", "New window": "window", "View side by side": "window",
  // Nothing here to refresh, to circle or to recalculate: each says so.
  "Refresh all": "toast", "Circle values that are not allowed": "toast", "Calculate now": "toast", "Calculate sheet": "toast",
  // With nothing typed beside data, flash fill says what it needs.
  "Flash fill": "toast", "Solver…": "dialog", "Data table…": "dialog", "Scenarios…": "dialog", "Forecast sheet…": "dialog",
  "Summarize…": "summarize",
  "Filter…": "dialog", "Analyze…": "analyze", "Dashboards": "dialog", "Data tools…": "dialog",
  "SQL workspace": "sql", "Custom functions": "functions", "Change history": "dialog", "Compute and size…": "dialog",
  "Evidence pack…": "dialog",
  "Rename sheet…": "dialog", "Unhide sheet…": "toast", "Tab color…": "dialog", "Delete sheet…": "dialog",
  "Row height…": "dialog", "Column width…": "dialog",
  // Linked tables: the test server has no connection, so "Link a table…" says so in a toast.
  "Link a table…": "toast", "Linked tables…": "dialog",
  "Command palette": "dialog", "Function help": "dialog", "Keyboard shortcuts": "dialog", "Tips for this workbook": "dialog",
  // The guided tour's card is a non-modal dialog; Escape (closeAll) ends the tour.
  "Take the tour": "dialog",
};
const CHANGES = new Set(["Total row on or off", "Banded rows on or off", "New sheet", "Sheet", "Sample: US flights", "Bold", "Italic", "Underline", "Number: 1,234.56", "Percent: 12.35%",
  "Currency: $1,234.56", "Date: 2026-11-01", "General number format", "Merge cells", "Merge and center", "Merge each row", "Unmerge cells",
  "Format painter", "Clear formatting", "Unfreeze columns", "Unfreeze rows", "All workbooks", "Chart",
  "Duplicate sheet", "Move sheet left", "Move sheet right", "Hide sheet", "Turn sheet into a table", "Fit column width",
  // How the sheet is shown, not what is in it.
  "Show formulas", "Page-break preview", "Mark possible mistakes",
  // The same, each with its own test: e2e/viewoptions.spec.ts and e2e/formatcells.spec.ts.
  "Full screen", "Split into four panes", "Split left and right", "Split top and bottom", "R1C1 references", "Gridlines", "Row and column headings", "Calculate automatically",
  // They write in the selected cells or put something on the sheet: e2e/clipboard.spec.ts and e2e/insert.spec.ts.
  "Paste values", "Checkbox", "Text box",
  // Page setup, kept with the sheet: e2e/print.spec.ts.
  "Set print area", "Cut", "Copy", "Paste", "Clear contents", "Select all", "Show comments", "Strikethrough", "Auto-fit row height",
  "Rectangle", "Rounded rectangle", "Ellipse", "Line", "Arrow", "Callout", "Insert table rows above", "Delete table rows", "Insert row above", "Insert row below", "Insert column left", "Insert column right",
  "Sum", "Average", "Count numbers", "Count all", "Min", "Max", "Clear print area", "Page break above row", "Page break left of column", "Remove page break above row", "Remove page break left of column",
  "Hide row", "Unhide rows", "Hide column", "Unhide columns", "Group rows", "Group columns"]);
/** Cell formats behind "More tools". */
const FORMATS = new Set(["Clear formatting", "Strikethrough", "Vertical alignment", "Wrap text", "Text color", "Fill color", "Alignment"]);
const label = (l: string) => l.replace(/^✓ /, "").replace(/^Freeze (columns|rows) .*/, "Freeze $1").replace(/^(Set print area) to .*|^((?:Remove p|P)age break (?:above row|left of column)) .*/, "$1$2");
CHANGES.add("Freeze columns").add("Freeze rows");

test("U.T05: every visible menu and toolbar command works or says why; tools leave the workbook unchanged", async ({ page }) => {
  // It runs some 150 commands and waits after each one: 3 to 4 minutes, more on a slow machine.
  test.setTimeout(480_000);
  const wb = await server.createWorkbook("Inventory"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "t", sql: "SELECT * FROM (VALUES (1, 'a'), (2, 'b'), (3, 'c')) v(x, y)" });
  await ws.call("sheet_create", { name: "S" });
  await ws.call("sheet_set", { sheet: 1, inputs: [{ row: 0, column: 0, value: "10" }, { row: 1, column: 0, value: "20" }] });
  const before = await persisted(ws);
  await page.goto(`${server.url}/w/${wb}`);
  const tools = page.getByRole("toolbar", { name: "Workbook tools" });
  const problems: string[] = [];

  const cells = async () => JSON.stringify((await ws.call("sheet_fetch", { sheet: 1, row_start: 0, row_count: 2, column_count: 1 })).rows);
  const undoAndRedo = async (undo: () => Promise<void>, redo: () => Promise<void>) => {
    const was = await cells();
    await undo();
    await expect.poll(cells).not.toBe(was);
    await expect(tools.getByRole("button", { name: "Redo", exact: true })).toBeEnabled();
    await redo();
    await expect.poll(cells).toBe(was);
    await expect(tools.getByRole("button", { name: "Redo", exact: true })).toBeDisabled();
    await expect(tools.getByRole("button", { name: "Undo", exact: true })).toBeEnabled();
  };

  for (const tab of [/^t/, /^S/]) {
    await page.getByRole("tab", { name: tab }).click();
    await expect(page.getByRole("tab", { name: tab })).toHaveAttribute("aria-selected", "true");
    if (tab.source === "^t") await expect(tools.getByRole("button", { name: "Filter", exact: true })).toBeEnabled();
    for (const menu of MENUS) {
      for (const item of await menuItems(page, menu)) {
        const key = item.under === "Export" ? `Export ${item.label}` : label(item.label);
        if (item.reason !== null) {
          if (!item.reason) problems.push(`${tab.source} ${menu} › ${item.label}: disabled without a reason`);
          continue;
        }
        if (CHANGES.has(key)) continue;
        // The theme already chosen is shown checked; choosing it again changes nothing.
        if (item.label.startsWith("✓ ") && key.endsWith(" theme")) continue;
        if (/^Undo\b/.test(key)) {
          // Undo is the workbook's own, in a Table and in cells alike. It takes back the last
          // change (the two values set above), and Redo, now offered, puts it back.
          await undoAndRedo(() => runItem(page, menu, item.label, item.under), () => menuCommand(page, menu, /^Redo/));
          continue;
        }
        if (/^Redo\b/.test(key)) { problems.push(`${tab.source} ${menu} › ${item.label}: there is nothing to redo`); continue; }
        const want = OPENS[key];
        if (!want) { problems.push(`${tab.source} ${menu} › ${item.label}: not in the inventory`); continue; }
        const got = await outcome(page, () => runItem(page, menu, item.label, item.under));
        if (got !== want) problems.push(`${tab.source} ${menu} › ${item.label}: expected ${want}, got ${got}`);
        await closeAll(page);
        if (key === "Refresh all") {
          // It read the table's query again, which cannot be undone: Undo says so and does not take
          // back the change before it. A new change is the next one to undo.
          const was = await cells();
          await tools.getByRole("button", { name: "Undo", exact: true }).click();
          await expect(page.locator(".toast")).toContainText("“refresh” cannot be undone: it replaced the table's rows with a new result of its query");
          expect(await cells()).toBe(was);
          for (const value of ["11", "10"]) await ws.call("sheet_set", { sheet: 1, inputs: [{ row: 0, column: 0, value }] });
          await closeAll(page);
        }
      }
    }
    // The toolbar: every visible button opens its tool, or is disabled with a reason.
    const TOOLBAR: Record<string, Outcome> = {
      "Explorer": "explorer", "Get data": "dialog", "Filter": "dialog", "Sort": "menu", "Find": "find", "Names": "dialog",
      // The Table group, while the active cell is in a Table: its name (a menu), and its two tools.
      "Table t": "menu", "Add column": "dialog", "Summarize": "summarize",
      "AutoSum": "menu", "Pivot table": "dialog", "SQL": "sql", "Custom functions": "functions", "Export": "menu",
    };
    for (const button of await tools.getByRole("button").all()) {
      if (!(await button.isVisible())) continue;
      const name = (await button.getAttribute("aria-label"))!;
      // The cell formats change the sheet on purpose: checked in the apply / undo / reload test
      // below. A chart of cells changes it too.
      if (await button.evaluate((b) => !!b.closest(".format-bar"))) continue;
      if (name === "Insert chart") continue;
      // Copies a format, to change other cells with: e2e/formatpainter.spec.ts.
      if (name === "Format painter") continue;
      if (name === "More tools") {
        // The tools that wait in the panel: each opens its tool too.
        await button.click();
        const inPanel = page.getByRole("group", { name: "More tools" }).getByRole("button");
        const waiting = await inPanel.evaluateAll((bs) => bs.filter((b) => b.getClientRects().length).map((b) => ({ name: b.getAttribute("aria-label")!, off: b.matches(":disabled, [aria-disabled=true]"), title: b.getAttribute("title") })));
        await page.keyboard.press("Escape");
        expect(waiting.map((w) => w.name)).toEqual(expect.arrayContaining(["Explorer", "Find", "Names", "SQL", "Export"]));
        for (const w of waiting) {
          if (w.off) { if (!w.title) problems.push(`${tab.source} More tools ${w.name}: disabled without a reason`); continue; }
          // The rest are cell formats, which change the sheet.
          if (FORMATS.has(w.name.replace(/:.*/, ""))) continue;
          const want = TOOLBAR[w.name];
          if (!want) { problems.push(`${tab.source} More tools ${w.name}: not in the inventory`); continue; }
          const got = await outcome(page, () => moreTool(page, w.name));
          if (got !== want) problems.push(`${tab.source} More tools ${w.name}: expected ${want}, got ${got}`);
          await closeAll(page);
          // The explorer toggles, and a toggle leaves the panel open: put it back.
          if (w.name === "Explorer") { await page.getByRole("group", { name: "More tools" }).getByRole("button", { name: "Explorer", exact: true }).click(); await page.keyboard.press("Escape"); }
        }
        continue;
      }
      if (await button.isDisabled()) {
        if (!(await button.getAttribute("title"))) problems.push(`${tab.source} toolbar ${name}: disabled without a reason`);
        continue;
      }
      if (name === "Undo") {
        await undoAndRedo(() => button.click(), () => tools.getByRole("button", { name: "Redo", exact: true }).click());
        continue;
      }
      const want = TOOLBAR[name];
      if (!want) { problems.push(`${tab.source} toolbar ${name}: not in the inventory`); continue; }
      const got = await outcome(page, () => button.click());
      if (got !== want) problems.push(`${tab.source} toolbar ${name}: expected ${want}, got ${got}`);
      await closeAll(page);
      // The explorer toggles: put it back.
      if (name === "Explorer") await button.click();
    }
  }
  expect(problems).toEqual([]);
  // Opening and closing every tool saved nothing.
  expect(await persisted(ws)).toEqual(before);
  ws.close();
});

/** The displayed value of a sheet cell, as exposed to assistive technology. */
async function shown(page: Page, r: number, c: number): Promise<string> {
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < r; i++) await page.keyboard.press("ArrowDown");
  for (let i = 0; i < c; i++) await page.keyboard.press("ArrowRight");
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const id = await page.locator(".grid-host").getAttribute("aria-activedescendant");
  return (await page.locator(`#${id}`).textContent()) ?? "";
}

async function select(page: Page, r: number, c: number): Promise<void> {
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < r; i++) await page.keyboard.press("ArrowDown");
  for (let i = 0; i < c; i++) await page.keyboard.press("ArrowRight");
}

test.describe("in another locale and time zone", () => {
  // Far from UTC and with a comma decimal: explicit formats must not move.
  test.use({ locale: "de-DE", timezoneId: "Pacific/Kiritimati" });

  test("U.T05: format examples apply as shown, undo, survive a reload; statistics use values; freeze and merge persist", async ({ page }) => {
    test.setTimeout(180_000);
    const wb = await server.createWorkbook("Formats"), ws = await server.connect(wb);
    await ws.call("sheet_create", { name: "S" });
    // 46327 is 2026-11-01 as a spreadsheet date serial (2026-01-01 is 46023, plus 304 days).
    await ws.call("sheet_set", { sheet: 0, inputs: [
      { row: 0, column: 0, value: "1234.56" }, { row: 1, column: 0, value: "0.1235" },
      { row: 2, column: 0, value: "1234.56" }, { row: 3, column: 0, value: "46327" },
    ] });
    await page.goto(`${server.url}/w/${wb}`);
    await page.getByRole("tab", { name: /^S/ }).click();
    await expect.poll(() => shown(page, 0, 0)).toBe("1234.56");

    // Each Format menu example is exactly what the cell shows.
    const examples: [number, string, string][] = [
      [0, "Number: 1,234.56", "1,234.56"], [1, "Percent: 12.35%", "12.35%"],
      [2, "Currency: $1,234.56", "$1,234.56"], [3, "Date: 2026-11-01", "2026-11-01"],
    ];
    for (const [row, item, display] of examples) {
      await select(page, row, 0);
      await menuCommand(page, "Format", item);
      await expect.poll(() => shown(page, row, 0)).toBe(display);
    }

    // Range statistics come from the values: 1234.56 + 0.1235 + 1234.56 = 2469.2435. The date is
    // counted and not added up.
    await select(page, 0, 0);
    for (let i = 0; i < 3; i++) await page.keyboard.press("Shift+ArrowDown");
    await expect(page.locator(".stats")).toContainText("Count 4");
    // German grouping: 2.469,24 (two decimals shown).
    const sum = async () => Number(/Sum ([^ ]+)/.exec((await page.locator(".stats").textContent()) ?? "")?.[1].replace(/\./g, "").replace(",", "."));
    await expect.poll(sum).toBeCloseTo(2469.2435, 2);

    // Undo takes the date format back, redo restores it; one step each.
    await select(page, 3, 0);
    await menuCommand(page, "Edit", /^Undo/);
    await expect.poll(() => shown(page, 3, 0)).toBe("46327");
    await expect(page.getByRole("toolbar", { name: "Workbook tools" }).getByRole("button", { name: "Redo", exact: true })).toBeEnabled();
    await menuCommand(page, "Edit", /^Redo/);
    await expect.poll(() => shown(page, 3, 0)).toBe("2026-11-01");

    // Merge B1:C1 and freeze the first column, then reload: all of it is kept.
    await select(page, 0, 1);
    await page.keyboard.press("Shift+ArrowRight");
    await runItem(page, "Format", "Merge cells", "Merge");
    await select(page, 0, 0);
    await menuCommand(page, "View", /^Freeze columns A–A/);
    await expect.poll(async () => (await ws.call<{ frozen_columns?: number }[]>("sheets"))[0].frozen_columns ?? 0).toBe(1);
    await page.reload();
    await page.getByRole("tab", { name: /^S/ }).click();
    for (const [row, , display] of examples) await expect.poll(() => shown(page, row, 0)).toBe(display);
    const sheets = await ws.call<{ name: string; frozen_columns?: number }[]>("sheets");
    expect(sheets.map((s) => [s.name, s.frozen_columns ?? 0])).toEqual([["S", 1]]);
    const layout = await ws.call<{ merged: unknown[] }>("sheet_layout", { sheet: 0 });
    expect(layout.merged).toHaveLength(1);
    expect(await ws.call("sheet_charts", { sheet: 0 })).toEqual([]);
    ws.close();
  });
});

// Clicking the tab that is already open keeps what the user set up there: the table is not
// reopened (which reset its sort and left the grid without columns for a moment, so a quick
// right-click on a header opened no menu), and the sheet keeps its selection.
test("clicking the open tab keeps the table's view and the sheet's selection", async ({ page }) => {
  const wb = await server.createWorkbook("Same tab"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "t", sql: "SELECT i AS n FROM range(5) r(i)" });
  await ws.call("sheet_create", { name: "S" });
  const opens: string[] = [];
  page.on("websocket", (sock) => sock.on("framesent", (f) => { if (String(f.payload).includes('"op":"sheet_table_fetch"')) opens.push(String(f.payload)); }));
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^t/ }).click();
  await expect(page.getByRole("grid", { name: "Sheet t" })).toBeVisible();
  await expect.poll(() => opens.length).toBeGreaterThan(0);
  const before = opens.length;
  await page.getByRole("tab", { name: /^t/ }).click();
  await page.locator(".grid-scroller").click({ button: "right", position: { x: 70, y: 12 } });
  await expect(page.getByRole("menu")).toBeVisible();
  await page.keyboard.press("Escape");
  expect(opens.length).toBe(before);

  await page.getByRole("tab", { name: /^S/ }).click();
  await expect(page.getByRole("grid", { name: "Sheet S" })).toBeVisible();
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+g");
  const field = page.getByRole("dialog", { name: "Go to" }).getByLabel("Cell, range or name");
  await field.fill("C5");
  await field.press("Enter");
  await expect(page.locator(".cell-ref")).toHaveText("C5");
  await page.getByRole("tab", { name: /^S/ }).click();
  await expect(page.locator(".cell-ref")).toHaveText("C5");
  ws.close();
});

test("U.T05: context menus give a reason for every disabled command; sheet constraints are kept", async ({ page }) => {
  const wb = await server.createWorkbook("Context menus"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "one", sql: "SELECT 1 AS x" });
  await ws.call("sheet_create", { name: "Only" });
  await page.goto(`${server.url}/w/${wb}`);

  /** Every disabled item of the open menu, with its reason. */
  const disabled = async () => {
    const menu = page.getByRole("menu");
    await expect(menu).toBeVisible();
    const out: [string, string][] = [];
    for (const item of await menu.getByRole("menuitem").all()) {
      if ((await item.getAttribute("aria-disabled")) !== "true") continue;
      out.push([(await item.locator("span").first().textContent())!, (await item.getAttribute("title")) ?? ""]);
    }
    await page.keyboard.press("Escape");
    return out;
  };

  // The last sheet, after the Table's: it cannot move further, and says so.
  await page.getByRole("tab", { name: /^Only/ }).click({ button: "right" });
  expect(await disabled()).toEqual([["Move sheet right", "Already last"]]);

  // A one-column table without a sort: the header menu says why.
  await page.getByRole("tab", { name: /^one/ }).click();
  await expect(page.getByRole("grid", { name: "Sheet one" })).toBeVisible();
  await page.locator(".grid-scroller").click({ button: "right", position: { x: 70, y: 12 } });
  expect(await disabled()).toEqual([["Add to sort", "First sort by another column"], ["Hide column", "The last visible column stays"]]);

  // A sheet name already in use is refused with the reason; nothing changes.
  await ws.call("sheet_create", { name: "Second" });
  await page.reload();
  await page.getByRole("tab", { name: /^Second/ }).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Rename sheet…" }).click();
  const dialog = page.getByRole("dialog", { name: "Rename sheet" });
  await dialog.getByRole("textbox", { name: "Name" }).fill("Only");
  await dialog.getByRole("button", { name: "Rename" }).click();
  // U.11a: the reason shows in the dialog, on the field, not only in a toast.
  await expect(dialog.getByRole("alert")).not.toBeEmpty();
  await expect(dialog.getByRole("textbox", { name: "Name" })).toHaveAttribute("aria-invalid", "true");
  expect((await ws.call<{ name: string }[]>("sheets")).map((s) => s.name)).toEqual(["one", "Only", "Second"]);
  ws.close();
});

// Its own server with sign-in, the admin created from the environment.
const ADMIN = { email: "admin@example.com", password: "correct horse battery" };
const accounts = new Server(["--auth", "accounts"], { ALEPHGRID_BOOTSTRAP_EMAIL: ADMIN.email, ALEPHGRID_BOOTSTRAP_PASSWORD: ADMIN.password });
test.afterAll(async () => accounts.dispose());

test("U.T05: a viewer sees which commands their role does not allow, and why", async ({ page, browser }) => {
  await accounts.start();
  await page.goto(`${accounts.url}/login`);
  const json = async (path: string, method = "GET", body?: unknown) => page.evaluate(async ({ path, method, body }) => {
    const r = await fetch(path, { method, headers: { "Content-Type": "application/json", "X-Alephgrid-CSRF": "1" }, body: body === undefined ? undefined : JSON.stringify(body) });
    if (!r.ok) throw new Error(`${path}: ${r.status} ${await r.text()}`);
    return r.status === 204 ? null : r.json();
  }, { path, method, body });
  await json("/api/auth/login", "POST", ADMIN);
  const me = await json("/api/me");
  const general = (await json("/api/spaces")).find((s: { name: string }) => s.name === "General").id;
  const workbook = (await json("/api/workbooks", "POST", { name: "Read me", space: general })).id;
  await page.evaluate(async (workbook) => new Promise((ok, fail) => {
    const ws = new WebSocket(`ws://${location.host}/ws/${workbook}`);
    ws.onmessage = (m) => {
      const msg = JSON.parse(String(m.data));
      if (msg.event === "hello") ws.send(JSON.stringify({ id: 1, op: "sheet_create", name: "S" }));
      else if (msg.id === 1) { ws.close(); msg.ok ? ok(null) : fail(new Error(msg.error)); }
    };
  }), workbook);
  const { code } = await json(`/api/orgs/${me.orgs[0].org.id}/invites`, "POST",
    { email: "vic@example.com", org_role: "member", space: general, space_role: "viewer", days: 7 });

  const vic = await (await browser.newContext()).newPage();
  await vic.addInitScript(() => { try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ } });
  await vic.goto(`${accounts.url}/login`);
  await vic.evaluate(async (code) => {
    const r = await fetch("/api/invites/accept", { method: "POST", headers: { "Content-Type": "application/json", "X-Alephgrid-CSRF": "1" },
      body: JSON.stringify({ code, name: "Vic", password: "a long enough password" }) });
    if (!r.ok) throw new Error(await r.text());
  }, code);
  await vic.goto(`${accounts.url}/w/${workbook}`);
  await vic.getByRole("tab", { name: /^S/ }).click();
  await expect(vic.getByText("View only", { exact: true }).first()).toBeVisible();

  // Commands that would change the workbook are disabled with the reason; viewing ones work.
  await vic.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "File", exact: true }).click();
  const file = vic.getByRole("menu", { name: "File" });
  for (const name of [/^New sheet/, /^Get data…/, /^Rename workbook…/]) {
    await expect(file.getByRole("menuitem", { name })).toHaveAttribute("aria-disabled", "true");
    await expect(file.getByRole("menuitem", { name })).toHaveAccessibleDescription("View only");
  }
  await expect(await menuItem(vic, /^Excel workbook/)).not.toHaveAttribute("aria-disabled", "true");
  await vic.keyboard.press("Escape");
  await vic.getByRole("navigation", { name: "Workbook menus" }).getByRole("button", { name: "Format", exact: true }).click();
  await expect(vic.getByRole("menu", { name: "Format" }).getByRole("menuitem", { name: /^Bold/ })).toHaveAccessibleDescription("View only");
  await vic.keyboard.press("Escape");
  const tools = vic.getByRole("toolbar", { name: "Workbook tools" });
  // What changes the workbook is not in the row (the menus say why); what a viewer can use is.
  await expect(tools.getByRole("button", { name: "Get data" })).toBeHidden();
  await expect(tools.getByRole("button", { name: "Find", exact: true })).toBeEnabled();
  await vic.context().close();
});

test("U.T05: Analyze in a workbook without tables says what it needs", async ({ page }) => {
  const wb = await server.createWorkbook("No tables"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "S" });
  ws.close();
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^S/ }).click();
  await menuCommand(page, "Data", /^Analyze…/);
  const pane = page.getByRole("complementary", { name: "Analyze" });
  await expect(pane.getByRole("status")).toHaveText("Analyze summarizes tables, and this workbook has none yet. Import a file, or turn a sheet into a table from its tab menu (Turn sheet into a table).");
  // Nothing to run against: Run is not offered.
  await expect(pane.getByRole("button", { name: "Run", exact: true })).toHaveCount(0);
});
