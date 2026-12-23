// The home page of a local server without teams: ways to start, the workbooks, agents and data.

import { expect, test, type Page } from "@playwright/test";
import { Server } from "./server";

const server = new Server([], {}, false);
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

const names = (page: Page) => page.locator(".hm-open").allTextContents();

async function make(page: Page, name: string, csv?: string): Promise<string> {
  return page.evaluate(async ({ name, csv }) => {
    const headers = { "X-Alephgrid-Local": localStorage.getItem("ag.local") ?? "", "X-Alephgrid-CSRF": "1" };
    const made = await fetch("/api/workbooks", { method: "POST", headers: { ...headers, "Content-Type": "application/json" }, body: JSON.stringify({ name }) });
    const { id } = await made.json() as { id: string };
    if (csv) {
      const r = await fetch(`/api/workbooks/${id}/import?filename=data.csv`, { method: "POST", headers, body: csv });
      if (!r.ok) throw new Error(await r.text());
    }
    return id;
  }, { name, csv });
}

async function choose(page: Page, workbook: string, item: RegExp): Promise<void> {
  await page.getByRole("button", { name: `${workbook} options`, exact: true }).click();
  await page.getByRole("menuitem", { name: item }).click();
}

test("home starts, finds, shows and manages workbooks", async ({ page }) => {
  await page.goto(server.launchUrl());
  await expect(page.locator(".hm-tile")).toHaveCount(4);
  await expect(page.getByText("No workbooks yet")).toBeVisible();

  const orders = await make(page, "Orders", "city,total\nPune,12\nDelhi,30\n");
  await make(page, "Budget", "month,amount\nJan,5\n");
  await make(page, "Plans");
  await page.goto(server.url);
  await expect(page.locator(".hm-card")).toHaveCount(3);

  await test.step("a workbook that was opened shows its first cells", async () => {
    await page.goto(`${server.url}/w/${orders}`);
    await expect(page.locator(".grid-host").first()).toBeVisible();
    await page.goto(server.url);
    const card = page.locator(".hm-card", { hasText: "Orders" });
    await expect(card.locator(".thumb")).toContainText("Pune");
    await expect(card.locator(".thumb .head").first()).toHaveText("city");
  });

  await test.step("search filters by name, / focuses it, and Clear search brings all back", async () => {
    await page.locator("h2").first().click();
    await page.keyboard.press("/");
    await page.keyboard.type("bud");
    expect(await names(page)).toEqual(["Budget"]);
    await page.keyboard.type("zzz");
    await page.getByRole("button", { name: "Clear search" }).click();
    await expect(page.locator(".hm-card")).toHaveCount(3);
  });

  await test.step("the sort and the list are remembered", async () => {
    await page.getByLabel("Sort workbooks").click();
    await page.getByRole("option", { name: "Name", exact: true }).click();
    await page.getByRole("button", { name: "List", exact: true }).click();
    await page.reload();
    await expect(page.getByRole("table", { name: "Workbooks" })).toBeVisible();
    expect(await names(page)).toEqual(["Budget", "Orders", "Plans"]);
    await page.getByRole("button", { name: "Cards", exact: true }).click();
  });

  await test.step("arrows move between cards and Shift+F10 opens the menu", async () => {
    await page.locator(".hm-open").first().focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.locator(".hm-open").nth(1)).toBeFocused();
    await page.keyboard.press("Shift+F10");
    await expect(page.getByRole("menuitem", { name: "Duplicate" })).toBeVisible();
    await page.keyboard.press("Escape");
  });

  await test.step("rename, duplicate, delete and undo", async () => {
    await choose(page, "Plans", /Rename/);
    await page.getByLabel("Name", { exact: true }).fill("Plans 2027");
    await page.getByRole("button", { name: "Rename", exact: true }).click();
    await expect(page.getByRole("link", { name: "Plans 2027", exact: true })).toBeFocused();
    await choose(page, "Orders", /Duplicate/);
    const copy = page.getByRole("link", { name: "Copy of Orders", exact: true });
    await expect(copy).toBeVisible();
    await choose(page, "Copy of Orders", /Delete/);
    await expect(page.getByText("Delete “Copy of Orders”?")).toBeVisible();
    await page.locator(".backdrop").getByRole("button", { name: "Delete", exact: true }).click();
    await expect(copy).toHaveCount(0);
    await page.getByRole("button", { name: "Undo" }).click();
    await expect(copy).toBeVisible();
  });

  await test.step("the agent command gets a real key", async () => {
    await expect(page.locator(".hm-panel .connect-code")).toContainText("YOUR_KEY");
    await page.getByRole("button", { name: "Create key" }).click();
    await expect(page.locator(".hm-panel .connect-code")).not.toContainText("YOUR_KEY");
    await expect(page.getByRole("button", { name: "1 key in use" })).toBeVisible();
  });

  await test.step("a source opens in a new workbook", async () => {
    await page.locator(".hm-sources button", { hasText: "Postgres" }).click();
    await expect(page).toHaveURL(/\/w\//);
    await expect(page.getByLabel("Host")).toBeVisible();
  });

  await page.goto(server.url);
  for (const width of [360, 768, 1100, 1440, 1920]) {
    await page.setViewportSize({ width, height: 900 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), `sideways scroll at ${width}`).toBeLessThanOrEqual(0);
  }
});

test("a window that can only read says so and changes nothing", async ({ browser }) => {
  const page = await (await browser.newContext()).newPage();
  await page.goto(server.url);
  await expect(page.getByText("This window can only read.")).toBeVisible();
  for (const tile of await page.locator(".hm-tile").all()) await expect(tile).toBeDisabled();
});

test("Get data that is cancelled or left leaves no workbook behind", async ({ page }) => {
  await page.goto(server.launchUrl());
  // The page trades its one-use launch ticket for a session after it loads. Leaving before the
  // answer arrives loses both, so wait until the window can make changes, as a person would.
  await expect(page.locator(".hm-tile", { hasText: "Get data" })).toBeEnabled();
  await page.goto(`${server.url}/?in=trash`);
  await page.goto(server.url);
  const count = () => page.evaluate(async () => [(await (await fetch("/api/workbooks")).json()).length, (await (await fetch("/api/trash")).json()).length]);
  const before = await count();
  const open = async () => {
    await page.locator(".hm-tile", { hasText: "Get data" }).click();
    await expect(page.locator(".gd-drop")).toBeVisible();
  };
  await open();
  await page.keyboard.press("Escape");
  await expect(page.locator(".hm-start")).toBeVisible();
  expect(await count()).toEqual(before);
  await open();
  await page.goBack();
  await expect(page.locator(".hm-start")).toBeVisible();
  await expect(page.locator(".gd-drop")).toHaveCount(0);
  expect(await count()).toEqual(before);
  // A closed page cannot clean up: the next home page does.
  await open();
  await page.goto("about:blank");
  await page.goto(server.url);
  await expect(page.locator(".hm-start")).toBeVisible();
  await expect.poll(count).toEqual(before);
  await expect(page.getByText("Your agent can read these workbooks. Unless you set a workbook otherwise, small changes apply at once and can be undone; deletions and large overwrites wait for you.")).toBeVisible();
});
