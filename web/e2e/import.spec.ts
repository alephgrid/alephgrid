// 2.05 and 2.03 in the browser: preview, type overrides, actionable errors with a one-click
// fix, cancelling before and during an import, and xlsx compatibility notes.

import { mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { Server, pick, getFile } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

/** Upload directories left behind: `.uploads/<workbook>/<upload>/` (each workbook keeps its own folder). */
function uploadsLeft(): number {
  try {
    const root = join(server.dataDir, ".uploads");
    return readdirSync(root).reduce((n, wb) => n + readdirSync(join(root, wb)).length, 0);
  } catch {
    return 0;
  }
}

async function newWorkbook(page: Page, name: string): Promise<string> {
  const wb = await server.api<{ id: string }>("/api/workbooks", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name }),
  });
  await page.goto(`${server.url}/w/${wb.id}`);
  await expect(page.locator(".status-dot.status-open")).toBeVisible();
  return wb.id;
}

function give(page: Page, name: string, text: string | Buffer, mimeType = "text/csv") {
  return getFile(page, { name, mimeType, buffer: Buffer.isBuffer(text) ? text : Buffer.from(text) });
}

test("preview shows detected types, overrides change the preview and the import", async ({ page }) => {
  const wb = await newWorkbook(page, "Preview");
  await give(page, "prices.csv", "code,amount\n007,1.5\n042,2.25\n");
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await expect(dialog).toContainText("CSV");
  const preview = dialog.getByRole("region", { name: "First rows" });
  await expect(preview.locator("tbody tr").first()).toContainText("007");
  await expect(dialog.getByRole("combobox", { name: "Type of amount" })).toHaveText("Number");
  await pick(dialog, "Type of amount", "Decimal, 2 places");
  await expect(preview.locator("tbody tr").first()).toContainText("1.50");
  await dialog.getByLabel("Table name").fill("price list");
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  await expect(page.getByRole("tab", { name: /price_list/ })).toBeVisible();
  await expect(page.locator(".toast-success")).toContainText("price_list: 2 rows added");
  const csv = await server.exportCsv(wb, { table: "price_list" });
  expect(csv).toBe("code,amount\n007,1.50\n042,2.25\n");
  expect(uploadsLeft()).toBe(0);
});

test("a failing import explains the problem and the suggested fix imports it", async ({ page }) => {
  await newWorkbook(page, "Fix");
  let text = "n,label\n";
  for (let i = 0; i < 120_000; i++) text += `${i},x\n`;
  text += "oops,last\n";
  await give(page, "late.csv", text);
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  await expect(dialog.getByRole("alert")).toContainText('Line 120,002: “oops” in n cannot be read as “Whole number”');
  await dialog.getByRole("button", { name: "Read “n” as Text" }).click();
  await expect(page.getByRole("tab", { name: /late/ })).toBeVisible();
  await expect(page.locator(".toast-success")).toContainText("120,001 rows");
  expect(uploadsLeft()).toBe(0);
});

test("cancelling the preview leaves nothing behind", async ({ page }) => {
  const wb = await newWorkbook(page, "Cancel preview");
  await give(page, "t.csv", "a\n1\n");
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toHaveCount(0);
  await expect.poll(uploadsLeft).toBe(0);
  const info = await server.api<{ tables: unknown[] }>(`/api/workbooks/${wb}`);
  expect(info.tables).toEqual([]);
});

test("a running import can be stopped and retried", async ({ page }) => {
  const wb = await newWorkbook(page, "Stop");
  // Large enough that the import is still running when Stop is pressed; written to disk
  // because Playwright limits in-memory files to 50 MB.
  const lines = ["a,b,c,d"];
  for (let i = 0; i < 4_000_000; i++) lines.push(`${i},${(i * 7) % 1000},${i % 13},text ${i % 101}`);
  const scratch = mkdtempSync(join(tmpdir(), "alephgrid-big-"));
  const file = join(scratch, "big.csv");
  writeFileSync(file, lines.join("\n") + "\n");
  await getFile(page, file);
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  rmSync(scratch, { recursive: true }); // it is on the server now; 100 MB
  await expect(dialog.locator(".import-progress progress")).toBeVisible();
  await dialog.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(dialog.getByRole("alert")).toHaveText("Cancelled.");
  let info = await server.api<{ tables: unknown[] }>(`/api/workbooks/${wb}`);
  expect(info.tables).toEqual([]);
  // The same upload imports when tried again.
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  await expect(page.getByRole("tab", { name: /big/ })).toBeVisible({ timeout: 60_000 });
  info = await server.api<{ tables: { row_count: number }[] }>(`/api/workbooks/${wb}`);
  expect(info.tables).toEqual([expect.objectContaining({ row_count: 4_000_000 })]);
});

test("Stop counts even when it reaches the server before the import does", async ({ page }) => {
  const wb = await newWorkbook(page, "Stop early");
  await give(page, "early.csv", "a,b\n1,2\n3,4\n");
  const dialog = page.getByRole("dialog", { name: "Get data" });
  // The import's request is held until the server has refused to stop a job it does not know.
  let refused = () => {};
  const overtaken = new Promise<void>((r) => { refused = r; });
  page.on("response", (r) => { if (r.request().method() === "DELETE" && r.url().includes("/jobs/") && r.status() === 409) refused(); });
  // The writer is kept busy, so that a file this small is still waiting when Stop comes again.
  const ws = await server.connect(wb);
  let busy: Promise<unknown> = Promise.resolve();
  await page.route("**/uploads/*/import", async (route) => {
    await overtaken;
    busy = ws.call("create_table_from_query", { name: "busy", sql: "SELECT count(*) AS n FROM range(1000000000) r(i) WHERE i % 7 = 3" });
    await new Promise((r) => setTimeout(r, 100));
    await route.continue();
  }, { times: 1 });
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  await dialog.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(dialog.getByRole("alert")).toHaveText("Cancelled.");
  await busy;
  ws.close();
  let info = await server.api<{ tables: { name: string }[] }>(`/api/workbooks/${wb}`);
  expect(info.tables.map((t) => t.name)).toEqual(["busy"]);
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  await expect(page.getByRole("tab", { name: /early/ })).toBeVisible();
  info = await server.api<{ tables: { name: string }[] }>(`/api/workbooks/${wb}`);
  expect(info.tables.map((t) => t.name).sort()).toEqual(["busy", "early"]);
});

test("xlsx import lists sheets and compatibility notes before importing", async ({ page }) => {
  // Make an xlsx with an unsupported function through the server itself.
  const src = await server.api<{ id: string }>("/api/workbooks", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: "src" }),
  });
  await page.goto(`${server.url}/w/${src.id}`);
  await page.getByRole("button", { name: "New sheet", exact: true }).click();
  await page.getByRole("menuitem", { name: /New sheet/ }).click();
  await expect(page.getByRole("grid", { name: /Sheet/ })).toBeVisible();
  await page.locator(".grid-host").focus();
  await page.keyboard.type("=NOTREAL(1)");
  await page.keyboard.press("Enter");
  // Wait until the server has evaluated and saved it.
  await page.keyboard.press("ArrowUp");
  await expect(page.locator(".formula-input")).toHaveValue(/^=notreal\(1\)$/i);
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  const xlsx = Buffer.from(await (await fetch(`${server.url}/api/workbooks/${src.id}/export.xlsx`)).arrayBuffer());

  await newWorkbook(page, "Excel");
  await give(page, "model.xlsx", xlsx, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await expect(dialog).toContainText("1 sheet");
  await expect(dialog.getByRole("note")).toContainText("NOTREAL");
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  await expect(page.getByRole("tab", { name: /Sheet/ })).toBeVisible();
});

test("U.19: a file is reviewed before it is added: each column with its type over its first values", async ({ page }) => {
  await newWorkbook(page, "Review");
  await give(page, "people.csv", "name,age,joined\nAda,36,2024-01-05\nGrace,45,2023-11-20\nLin,,2025-02-01\n");
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await expect(dialog).toContainText("people.csv");
  const rows = dialog.getByRole("region", { name: "First rows" });
  const heads = rows.getByRole("columnheader");
  await expect(heads).toHaveCount(3);
  await expect(rows.locator("tbody tr").nth(1).locator("td")).toHaveText(["Grace", "45", "2023-11-20"]);
  await expect(heads.filter({ hasText: "age" }).getByRole("combobox", { name: "Type of age" })).toHaveText("Whole number");
  await expect(heads.filter({ hasText: "joined" }).getByRole("combobox", { name: "Type of joined" })).toHaveText("Date");
  await pick(dialog, "Type of age", "Number");
  await expect(rows.getByRole("combobox", { name: "Type of age" })).toHaveText("Number");
  await expect(rows.locator("tbody tr").first().locator("td").nth(1)).toHaveText("36");
  await dialog.getByRole("button", { name: "Add to workbook" }).click();
  await expect(page.getByRole("tab", { name: /people/ })).toBeVisible();
});

test("a decimal comma is guessed, said, and can be changed in the preview", async ({ page }) => {
  await newWorkbook(page, "Decimal comma");
  await give(page, "prices.csv", "item;price\nTea;12,50\nRice;3,10\n");
  const dialog = page.getByRole("dialog").filter({ hasText: "prices.csv" });
  const note = dialog.getByRole("note").filter({ hasText: "Decimal mark: Comma, guessed from the numbers in the file." });
  await expect(note).toBeVisible();
  await expect(dialog.getByRole("table").first()).toContainText("12.5");
  await note.getByRole("button", { name: "Change" }).click();
  await page.getByRole("option", { name: "Point (12.5)" }).click();
  await expect(note).toBeHidden();
  await expect(dialog.getByRole("table").first()).toContainText("12,50");
});

test("Get data lists what this server has not turned on, with the flag and no form", async ({ page }) => {
  // As it starts without `--features warehouses`.
  const plain = new Server(["--features", "review"]);
  await plain.start();
  await page.goto(`${plain.url}/w/${await plain.createWorkbook("One door")}`);
  await page.getByRole("button", { name: "Get data", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Get data" });
  await expect(dialog.getByRole("tab", { name: "File", exact: true })).toBeVisible();
  for (const [name, flag] of [["ADBC PostgreSQL, needs setup", "--adbc-driver"], ["ADBC Flight SQL, needs setup", "--adbc-driver"], ["S3, needs setup", "--features warehouses"]]) {
    await dialog.getByRole("tab", { name }).click();
    const pane = dialog.getByRole("tabpanel");
    await expect(pane).toContainText(flag);
    await expect(pane.getByRole("button", { name: "Copy" })).toBeVisible();
    await expect(pane.getByRole("textbox")).toHaveCount(0);
  }
  await plain.dispose();
});
