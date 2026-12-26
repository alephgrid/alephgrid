// Protect a sheet, versions, templates and links to a workbook: the main paths in the browser.
import { expect, test, type Page } from "@playwright/test";
import { Server, choose, goToCell, menuCommand } from "./server";

test.describe("on a server for one person", () => {
  const server = new Server();
  test.beforeAll(async () => server.start());
  test.afterAll(async () => server.dispose());

  const fromTemplate = async (page: Page, name: string) => {
    await page.goto(server.url);
    await page.getByRole("button", { name: "From template…" }).click();
    await page.getByRole("dialog", { name: "New from template" }).getByRole("button", { name: new RegExp(`^${name}`) }).click();
    await expect(page).toHaveURL(/\/w\//);
    await expect(page.getByRole("tab", { name: /Budget/ })).toBeVisible();
  };

  test("a protected sheet refuses typing until it is unprotected", async ({ page }) => {
    await fromTemplate(page, "Monthly budget");
    await menuCommand(page, "Sheet", "Protect sheet…");
    const dialog = page.getByRole("dialog", { name: /^Protect/ });
    await expect(dialog.getByLabel("Select locked cells")).toBeChecked();
    await expect(dialog.getByLabel("Insert rows")).not.toBeChecked();
    await dialog.locator("summary").filter({ hasText: "Password" }).click();
    await expect(dialog).toContainText("It is not strong security");
    await dialog.getByLabel("Password", { exact: true }).fill("one");
    await dialog.getByRole("button", { name: "Protect sheet" }).click();
    await expect(dialog.getByRole("alert")).toContainText("do not match");
    await dialog.getByLabel("Password again").fill("one");
    await dialog.getByRole("button", { name: "Protect sheet" }).click();
    await expect(dialog).toBeHidden();
    await goToCell(page, "B4");
    await page.keyboard.type("9");
    await expect(page.getByText("This sheet is protected")).toBeVisible();
    await page.keyboard.press("Escape");
    await menuCommand(page, "Sheet", "Unprotect sheet");
    await expect(page.getByText("is no longer protected")).toBeVisible();
  });

  const shot = async (page: Page, name: string) => { if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` }); };
  const typeAt = async (page: Page, cell: string, text: string) => { await goToCell(page, cell); await page.keyboard.type(text); await page.keyboard.press("Enter"); };
  const value = (page: Page) => page.getByRole("combobox", { name: "Cell value or formula", exact: true });

  test("everything is locked but the cells left open for typing", async ({ page }) => {
    await fromTemplate(page, "Monthly budget");
    await goToCell(page, "B4:B9");
    await menuCommand(page, "Sheet", "Protect sheet…");
    const dialog = page.getByRole("dialog", { name: /^Protect/ });
    await expect(dialog.getByRole("heading", { name: "Cells people can still edit" })).toBeVisible();
    // The selected cells are offered by the button; the field stays empty until something is meant.
    await expect(dialog.getByLabel("Range").first()).toHaveValue("");
    await expect(dialog.getByRole("button", { name: "Add B4:B9" })).toBeVisible();
    await dialog.getByLabel("Range").first().fill("nonsense");
    await dialog.getByRole("button", { name: "Protect sheet" }).click();
    await expect(dialog.getByText("Enter cells of this sheet, as in B4:B9.")).toBeVisible();
    await dialog.getByLabel("Range").first().fill("B4:B9");
    await shot(page, "protect-dialog");
    // A range that was written counts, also without its own button.
    await dialog.getByRole("button", { name: "Protect sheet" }).click();
    await expect(page.getByText("B4:B9 can still be edited.")).toBeVisible();
    await typeAt(page, "B4", "1234");
    await goToCell(page, "B4");
    await expect(value(page)).toHaveValue("1234");
    // Another cell is refused, and can be opened without unprotecting the sheet.
    await goToCell(page, "C5");
    const before = await value(page).inputValue();
    await page.keyboard.type("9");
    const card = page.locator(".lock-popover");
    await expect(card).toContainText("This sheet is protected");
    await expect(card.getByRole("button", { name: "Unprotect sheet" })).toBeVisible();
    await shot(page, "lock-card");
    await card.getByRole("button", { name: "Allow editing C5" }).click();
    await expect(page.getByText("C5 can be edited.")).toBeVisible();
    await typeAt(page, "C5", "77");
    await goToCell(page, "C5");
    await expect(value(page)).toHaveValue("77");
    await goToCell(page, "C6");
    const kept = await value(page).inputValue();
    await page.keyboard.type("9");
    await expect(card).toContainText("This sheet is protected");
    await page.keyboard.press("Escape");
    await expect(value(page)).toHaveValue(kept);
    expect(before).not.toBe("77");
  });

  test("opening a cell that was kept for some people says who can change it then", async ({ page }) => {
    const wb = await server.createWorkbook("Kept"), ws = await server.connect(wb);
    await ws.call("sheet_create", { name: "Data" });
    const allow = { select_locked: true, select_open: true, format_cells: false, format_columns: false, format_rows: false, insert_columns: false, insert_rows: false, delete_columns: false, delete_rows: false, sort: false, filter: false, objects: false };
    await ws.call("set_sheet_locks", { sheet: 0, locks: { sheet: true, has_password: false, ranges: [], allow, open: [], hidden: [], editable: [{ area: { row: 0, column: 0, rows: 3, columns: 1 }, people: [], roles: ["editor"] }] } });
    ws.close();
    await page.goto(`${server.url}/w/${wb}`);
    await goToCell(page, "A2");
    await page.keyboard.type("9");
    const card = page.locator(".lock-popover");
    await expect(card).toContainText("Only some people can change these cells.");
    await card.getByRole("button", { name: "Allow editing A2" }).click();
    const ask = page.getByRole("alertdialog", { name: "Allow editing A2?" });
    await expect(ask).toContainText("Everyone who can edit this workbook, and their agents, will be able to change it.");
    await ask.getByRole("button", { name: "Cancel" }).click();
    await typeAt(page, "A2", "5");
    await page.keyboard.press("Escape");
    await goToCell(page, "A2");
    await expect(value(page)).toHaveValue("");
    await page.keyboard.type("9");
    await card.getByRole("button", { name: "Allow editing A2" }).click();
    await ask.getByRole("button", { name: "Allow editing" }).click();
    await expect(page.getByText("A2 can be edited by everyone who can edit, and their agents.")).toBeVisible();
    await typeAt(page, "A2", "5");
    await goToCell(page, "A2");
    await expect(value(page)).toHaveValue("5");
  });

  test("a sheet that was unprotected can be protected again", async ({ page }) => {
    await fromTemplate(page, "Monthly budget");
    await menuCommand(page, "Sheet", "Protect sheet…");
    await page.getByRole("dialog", { name: /^Protect/ }).getByRole("button", { name: "Protect sheet" }).click();
    await expect(page.getByText("No cell can be changed.")).toBeVisible();
    await menuCommand(page, "Sheet", "Unprotect sheet");
    await page.getByRole("button", { name: "Protect again" }).click();
    await expect(page.getByText("is protected again")).toBeVisible();
    await goToCell(page, "B4");
    await page.keyboard.type("9");
    await expect(page.locator(".lock-popover")).toContainText("This sheet is protected");
  });

  test("a message from before is not over a dialog, one about it is", async ({ page }) => {
    await fromTemplate(page, "Monthly budget");
    await menuCommand(page, "Sheet", "Protect sheet…");
    await page.getByRole("dialog", { name: /^Protect/ }).getByRole("button", { name: "Protect sheet" }).click();
    await expect(page.getByText("No cell can be changed.")).toBeVisible();
    await menuCommand(page, "Sheet", "Change protection…");
    await expect(page.locator(".backdrop")).toBeVisible();
    const height = (at: string) => page.locator(at).evaluate((e) => Number(getComputedStyle(e).zIndex));
    const backdrop = await height(".backdrop");
    expect(await height(".toasts")).toBeLessThan(backdrop);
    await page.getByRole("dialog", { name: /^Protect/ }).getByRole("button", { name: "Save" }).click();
    await expect.poll(() => height(".toasts")).toBeGreaterThan(backdrop);
  });

  test("a version is saved, opened in a tab of its own, and restored", async ({ page, context }) => {
    await fromTemplate(page, "Monthly budget");
    await menuCommand(page, "File", "Save a version…");
    await page.getByRole("textbox", { name: "Name", exact: true }).fill("As planned");
    await page.getByRole("button", { name: "Save version" }).click();
    await goToCell(page, "A4");
    await page.keyboard.type("Changed");
    await page.keyboard.press("Enter");
    await menuCommand(page, "File", "Versions");
    const dialog = page.getByRole("dialog", { name: "Versions" });
    const [old] = await Promise.all([context.waitForEvent("page"), dialog.getByRole("link", { name: /Open As planned/ }).click()]);
    const bar = old.getByRole("region", { name: "Saved version" });
    await expect(bar).toContainText("Version “As planned” of Monthly budget");
    await expect(bar.getByRole("button", { name: "Restore this version…" })).toBeVisible();
    await expect(old.locator(".role-badge")).toBeHidden();
    await expect(old.getByRole("button", { name: "Get data" })).toBeHidden();
    await goToCell(old, "B4");
    await old.keyboard.type("9");
    await expect(old.locator(".lock-popover")).toContainText("This is a saved version");
    await shot(old, "version");
    await old.keyboard.press("Escape");
    await bar.getByRole("button", { name: "Open workbook" }).click();
    await expect(old).toHaveURL(page.url().replace(/[?#].*$/, ""));
    await old.close();
    await dialog.getByRole("button", { name: "Restore As planned" }).click();
    await page.getByRole("button", { name: "Restore this version" }).click();
    await expect(page.getByText("Restored “As planned”")).toBeVisible();
    await shot(page, "restored");
    await goToCell(page, "A4");
    await expect(page.getByRole("combobox", { name: "Cell value or formula", exact: true })).toHaveValue("Rent");
    // The chart beside the cells reads them again too.
    await expect(page.getByRole("img", { name: /^Planned and actual/ })).toHaveAccessibleName(/highest 1,400 at Rent/);
  });
});

test.describe("on a server with accounts", () => {
  const server = new Server(["--auth", "accounts"]);
  test.beforeAll(async () => server.start());
  test.afterAll(async () => server.dispose());

  // Each test may meet a new server: a worker starts again after a failure.
  const enter = async (page: Page) => {
    await page.goto(server.url);
    await page.getByLabel("Email").waitFor();
    if (await page.getByLabel("Setup code").isVisible()) {
      await page.getByLabel("Setup code").fill(/setup code (\S+)/.exec(server.output)![1]);
      await page.getByLabel("Your name").fill("Ada Admin");
      await page.getByLabel("Email").fill("admin@example.com");
      await page.getByLabel("Password").fill("correct horse battery");
      await page.getByRole("button", { name: "Create administrator" }).click();
      return;
    }
    await page.getByLabel("Email").fill("admin@example.com");
    await page.getByLabel("Password").fill("correct horse battery");
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
  };

  test("a link opens the workbook without an account until it is stopped", async ({ page, browser }) => {
    await enter(page);
    await page.getByRole("button", { name: "From template…" }).click();
    await page.getByRole("button", { name: /^Invoice/ }).click();
    await expect(page).toHaveURL(/\/w\//);
    await page.getByRole("button", { name: "Share", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: /^Share/ });
    await choose(dialog.getByLabel("What the link allows"), "Can view");
    await dialog.getByRole("button", { name: "Create link" }).click();
    const link = await dialog.getByLabel("New link").inputValue();
    const guest = await (await browser.newContext()).newPage();
    await guest.goto(link);
    await expect(guest.getByText("View only", { exact: true })).toBeVisible();
    await expect(guest.getByRole("button", { name: "Get data" })).toBeHidden();
    await expect(guest.getByRole("button", { name: "Find", exact: true })).toBeVisible();
    await expect(guest.getByRole("button", { name: "Export", exact: true })).toBeVisible();
    await expect(guest.getByRole("button", { name: "Share", exact: true })).toBeHidden();
    await goToCell(guest, "A1");
    await guest.keyboard.type("9");
    await expect(guest.locator(".lock-popover")).toContainText("You can only view this workbook");
    if (process.env.SHOTS) { await guest.screenshot({ path: `${process.env.SHOTS}/guest.png` }); await page.screenshot({ path: `${process.env.SHOTS}/share.png` }); }
    expect(guest.url()).not.toContain("#");
    await dialog.getByRole("button", { name: /^Turn off/ }).click();
    await expect(dialog.getByText("No active links.")).toBeVisible();
    const late = await (await browser.newContext()).newPage();
    await late.goto(link);
    await expect(late.getByRole("heading", { name: "This link no longer works" })).toBeVisible();
    await expect(late.getByRole("alert")).toContainText("Ask the person who sent it for a new one.");
    await expect(late.getByRole("link", { name: "Go to Alephgrid" })).toBeVisible();
    if (process.env.SHOTS) await late.screenshot({ path: `${process.env.SHOTS}/stopped-link.png` });
  });

  test("cells left open to some people are open to them only", async ({ page }) => {
    await enter(page);
    await page.getByRole("button", { name: "From template…" }).click();
    await page.getByRole("button", { name: /^Monthly budget/ }).click();
    await expect(page).toHaveURL(/\/w\//);
    await goToCell(page, "B4:B9");
    await menuCommand(page, "Sheet", "Protect sheet…");
    const dialog = page.getByRole("dialog", { name: /^Protect/ });
    await choose(dialog.getByLabel("Who can edit them"), "Only some people");
    // Ticking a person is enough: the range beside it is meant too.
    await dialog.getByLabel("Ada Admin (you)").check();
    if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/protect-people.png` });
    await dialog.getByRole("button", { name: "Protect sheet" }).click();
    await expect(page.getByText("B4:B9 can still be edited.")).toBeVisible();
    await goToCell(page, "B4");
    await page.keyboard.type("4321");
    await page.keyboard.press("Enter");
    await goToCell(page, "B4");
    await expect(page.getByRole("combobox", { name: "Cell value or formula", exact: true })).toHaveValue("4321");
  });

  test("a part of cells that are open to everyone cannot be kept for some, nor the other way", async ({ page }) => {
    await enter(page);
    await page.getByRole("button", { name: "From template…" }).click();
    await page.getByRole("dialog", { name: "New from template" }).getByRole("button", { name: /^Monthly budget/ }).click();
    await expect(page).toHaveURL(/\/w\//);
    await goToCell(page, "B4:B9");
    await menuCommand(page, "Sheet", "Protect sheet…");
    const dialog = page.getByRole("dialog", { name: /^Protect/ }), range = dialog.getByLabel("Range").first(), add = dialog.getByRole("button", { name: /^Add [A-Z]/ });
    const list = dialog.getByRole("list", { name: "Cells people can still edit" });
    await add.click();
    await expect(list.getByRole("listitem")).toHaveCount(1);
    await range.fill("B4:B5");
    await choose(dialog.getByLabel("Who can edit them"), "Only some people");
    await dialog.getByLabel("Ada Admin (you)").check();
    // Nothing is saved: not with its own button, and not with the main one.
    for (const press of [add, dialog.getByRole("button", { name: "Protect sheet" })]) {
      await press.click();
      await expect(dialog.getByText("B4:B5 overlaps B4:B9, which is open to everyone who can edit, and their agents. Remove B4:B9 first, or enter other cells.")).toBeVisible();
      await expect(list.getByRole("listitem")).toHaveCount(1);
    }
    // The way it names works, and the other way round is refused too.
    await dialog.getByRole("button", { name: "Remove B4:B9" }).click();
    await add.click();
    await expect(list).toContainText("Ada Admin");
    await range.fill("B4:B9");
    await choose(dialog.getByLabel("Who can edit them"), /^Everyone who can edit/);
    await add.click();
    await expect(dialog.getByText("B4:B9 overlaps B4:B5, which is open to Ada Admin. Remove B4:B5 first, or enter other cells.")).toBeVisible();
    // The very same cells take the new audience.
    await range.fill("B4:B5");
    await add.click();
    await expect(list.getByRole("listitem")).toHaveCount(1);
    await expect(list).toContainText("Everyone who can edit, agents too");
  });
});
