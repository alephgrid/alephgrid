// The launch gate for what the first release hides (src/features.ts): no word of a hidden
// feature may show in the interface of a server with default settings.
//
//   node scripts/hidden-words.mjs <launch url> [folder for screenshots]
//
// <launch url>: the one-time link of `alephgrid open --print`, for a server on an EMPTY data
// folder (the check makes a sample workbook there). It opens every screen, menu, dialog and
// the command palette, reads their text, names and tooltips, and exits with 1 on a finding.

import { chromium } from "@playwright/test";
import { mkdirSync } from "node:fs";

const [url, shots] = process.argv.slice(2);
if (!url) { console.error("usage: node scripts/hidden-words.mjs <launch url> [screenshots]"); process.exit(2); }
if (shots) mkdirSync(shots, { recursive: true });

const WORDS = [
  /\breviews?\b/i, /\breceipts?\b/i, /\bchangesets?\b/i, /\bevidence packs?\b/i, /\bassurance\b/i, /\bwitness/i, /\bledger\b/i, /\bredline\b/i,
  /\bapprov/i, /\bsign(s|ed|ing)?[- ]?off\b/i, /\bpropos/i, /\bbudgets?\b/i, /\bchecks and locks\b/i, /\bperiod locks?\b/i, /\blabels? of this table\b/i, /^label…/i,
  /\bspaces\b/i, /\b(new|this|a|the|to|of|your) space\b/i, /\bmembers?\b/i, /\bteams?\b/i, /^share\b/i, /\binvit/i, /\baccounts?\b/i, /\bsign (in|out)\b/i,
  /\borgani[sz]ation\b/i, /\badministration\b/i, /\bservice tokens?\b/i, /\bauditors?\b/i, /\brealms?\b/i, /\bcluster\b/i, /\bscim\b/i,
  /\bsnowflake\b/i, /\bbigquery\b/i, /\bathena\b/i, /\bdatabricks\b/i, /\bsalesforce\b/i, /\blake\b/i, /\bwrite-?back\b/i,
];

const browser = await chromium.launch();
const page = await (await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 })).newPage();
const findings = [], problems = [];
page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
let read = 0;

/** Read what the page shows now: text, accessible names, tooltips and placeholders. */
async function look(where, shot) {
  const strings = await page.evaluate(() => {
    const out = new Set();
    const seen = (e) => e.checkVisibility({ visibilityProperty: true });
    for (const e of document.querySelectorAll("body, body *")) {
      if (/^(SCRIPT|STYLE)$/.test(e.tagName) || !seen(e)) continue;
      for (const a of ["aria-label", "title", "placeholder", "alt"]) if (e.getAttribute(a)) out.add(e.getAttribute(a));
      if ([...e.childNodes].some((n) => n.nodeType === 3 && n.nodeValue.trim())) out.add(e.textContent.replace(/\s+/g, " ").trim());
    }
    return [...out];
  });
  if (!strings.length) problems.push(`${where}: nothing to read`);
  read += strings.length;
  for (const s of strings) for (const w of WORDS) if (w.test(s)) findings.push(`${where}: ${w} in “${s.slice(0, 140)}”`);
  if (shot && shots) await page.screenshot({ path: `${shots}/${shot}.png` });
}
/** One part of the check; a part that cannot run is a problem, not a pass. */
async function part(name, f) {
  try { await f(); } catch (e) { problems.push(`${name}: ${String(e.message).split("\n")[0]}`); }
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
}
const origin = new URL(url).origin;
const menu = page.locator(".menu");

page.setDefaultTimeout(8000);
await page.goto(url);
await page.locator(".home-local").waitFor();
await look("home, no workbooks", "home-first-use");
await page.getByRole("button", { name: "Try sample data" }).click();
await page.locator(".toolbar[data-table]").waitFor({ timeout: 180_000 });
await page.waitForTimeout(1500);
await look("workbook", "workbook");
const workbook = new URL(page.url()).pathname;

const menus = await page.locator(".menubar-item").allTextContents();
for (const m of menus) await part(`${m} menu`, async () => {
  await page.locator(".menubar-item", { hasText: m }).click();
  await menu.waitFor();
  await look(`${m} menu`, `menu-${m.toLowerCase()}`);
  const gaps = await menu.evaluate((e) => [...e.children].filter((c, i, all) => c.className.includes("menu-sep")
    && (i === 0 || i === all.length - 1 || all[i - 1].className.includes("menu-sep"))).length);
  if (gaps) problems.push(`${m} menu: a divider with nothing beside it`);
});
await part("command palette", async () => {
  await page.locator(".command-search").click();
  await page.locator(".dialog, [role=dialog]").first().waitFor();
  await look("command palette", "palette");
});
await part("connect popover", async () => {
  await page.getByRole("button", { name: "Connect agent" }).click();
  await page.getByRole("dialog", { name: "Connect your agent" }).waitFor();
  await look("connect popover", "connect");
  await page.getByRole("button", { name: "Create a connection" }).click();
  await page.getByText("shown only now").waitFor();
  for (const c of ["Claude Desktop", "Other", "Claude Code"]) {
    await page.getByRole("dialog", { name: "Connect your agent" }).getByRole("button", { name: c, exact: true }).click();
    await look(`connect popover, ${c}`, c === "Claude Code" ? "connect-made" : undefined);
  }
});
await part("Get data", async () => {
  await page.locator(".toolbar").getByRole("button", { name: "Get data" }).click();
  await page.locator(".gd-source").first().waitFor();
  await page.waitForTimeout(800);
  for (const t of await page.locator(".gd-source").all()) {
    const name = (await t.textContent()).trim();
    if (name === "SQL query") continue; // opens the workspace, read below
    await t.click();
    await page.waitForTimeout(200);
    await look(`Get data, ${name}`, `getdata-${name.toLowerCase()}`);
  }
});
const grid = await page.locator(".grid-wrap").boundingBox();
for (const [name, x, y] of [["column header", 130, 16], ["Table header", 130, 48], ["cell", 130, 90], ["row number", 20, 90], ["ordinary cell", 1250, 120]]) {
  await part(`right-click, ${name}`, async () => {
    await page.mouse.click(grid.x + x, grid.y + y, { button: "right" });
    await menu.waitFor();
    await look(`right-click, ${name}`, name === "column header" ? "menu-column" : undefined);
  });
}
await part("sheet tab menu", async () => {
  await page.locator(".tabs [role=tab]").first().click({ button: "right" });
  await menu.waitFor();
  await look("sheet tab menu");
});
for (const [m, item] of [["Tools", "Change history…"], ["Tools", "Compute and size…"], ["Tools", "Functions…"], ["Tools", "SQL workspace"], ["Data", "Connected Tables…"],
  ["Data", "Dashboards…"], ["Data", "Data tools…"], ["Data", "Analyze…"], ["Data", "Summarize…"], ["Help", "Formula help"], ["Help", "Keyboard shortcuts"], ["Help", "Take the tour"]]) {
  await part(item, async () => {
    await page.goto(origin + workbook);
    await page.locator(".toolbar[data-table]").waitFor();
    await page.locator(".menubar-item", { hasText: m }).click();
    await menu.getByRole("menuitem", { name: item }).click();
    await page.waitForTimeout(800);
    await look(item);
  });
}
await page.evaluate(() => localStorage.removeItem("alephgrid-tour")); // ends the tour
await part("other addresses", async () => {
  for (const path of ["/review", "/review/a/b", "/approve/x", "/login", "/setup", "/invite", "/nothing"]) {
    await page.goto(origin + path);
    await page.locator(".home-local").waitFor();
    if (new URL(page.url()).pathname !== "/") problems.push(`${path} does not go to the workbooks`);
    await look(path);
  }
  await page.goto(`${origin}/w/none`);
  await page.locator(".workbook-failure").waitFor();
  await look("a workbook that is not there");
});
await part("home", async () => {
  await page.goto(origin);
  await page.locator(".lh-more button").first().waitFor();
  await look("home", "home");
  await page.locator(".lh-more button").first().click();
  await menu.waitFor();
  await look("workbook options");
  await page.keyboard.press("Escape");
  await page.goto(`${origin}/?in=trash`);
  await page.getByRole("heading", { name: "Deleted workbooks" }).waitFor();
  await look("deleted workbooks");
});
if (shots) await part("dark", async () => {
  await page.evaluate(() => localStorage.setItem("alephgrid-theme", "dark"));
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto(origin);
  await page.locator(".lh-row a").first().waitFor();
  await page.screenshot({ path: `${shots}/home-dark.png` });
});
await browser.close();

for (const f of new Set(findings)) console.log(f);
for (const p of problems) console.log(`could not check: ${p}`);
console.log(`${read} strings read, ${new Set(findings).size} findings, ${problems.length} problems`);
process.exit(findings.length || problems.length ? 1 : 0);
