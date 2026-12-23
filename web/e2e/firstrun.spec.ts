// The first start of a local server without teams opens a sample workbook; later starts open
// the workbook used last, and someone who deleted the sample is not given it again.

import { expect, test } from "@playwright/test";
import { Server } from "./server";

// As a normal install: teams off, and only a window the server opened can make changes.
const server = new Server(["--features", "review"], {}, false);
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

test("the first start opens a sample, the next one opens it again, and a deleted one stays away", async ({ page }) => {
  test.setTimeout(240_000);
  // The sample never opens under automation, so this browser says it is a person's.
  await page.addInitScript(() => Object.defineProperty(navigator, "webdriver", { get: () => false }));
  await page.goto(server.launchUrl());
  // The page takes "?demo=…" off its address by itself.
  await expect(page).toHaveURL(/\/w\/[^/?#]+$/, { timeout: 180_000 });
  const opened = page.url();
  const books = () => page.evaluate(async () => (await (await fetch("/api/workbooks")).json()).length as number);
  expect(await books()).toBe(1);

  await page.goto("about:blank");
  await page.goto(server.launchUrl());
  await expect(page).toHaveURL(opened);

  // Opened by hand, the start page is the list.
  await page.goto(server.url);
  await expect(page.getByRole("main")).toBeVisible();
  expect(new URL(page.url()).pathname).toBe("/");

  const id = opened.split("/w/")[1].split(/[/?#]/)[0];
  const status = await page.evaluate(async (path) => {
    const local = localStorage.getItem("ag.local") ?? "";
    return (await fetch(path, { method: "DELETE", headers: { "X-Alephgrid-Local": local, "X-Alephgrid-CSRF": "1" } })).status;
  }, `/api/workbooks/${id}`);
  expect(status).toBeLessThan(300);
  await page.goto("about:blank");
  await page.goto(server.launchUrl());
  await expect(page.getByRole("main")).toBeVisible();
  await page.waitForTimeout(1_000);
  expect(new URL(page.url()).pathname).toBe("/");
  expect(await books()).toBe(0);
});
