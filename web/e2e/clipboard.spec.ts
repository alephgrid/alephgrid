// F.04a–d, clipboard: copies of filtered rows hold only the rows shown, cells copied in other
// spreadsheets paste with their values and formats (HTML table clipboard data), and cells
// copy between sheets and from a table into a sheet. The HTML fixtures below are written by
// hand after the clipboard formats other spreadsheets put next to their tab-separated text:
// class rules with `mso-number-format` and `x:num` raw values, or inline styles with
// `data-sheets-value` / `data-sheets-numberformat` JSON attributes.

import { expect, test, type Page } from "@playwright/test";
import { sheetTime, tableCell, valueOut } from "../src/tablevalues";
import type { Kind, PastedCell } from "../src/protocol";
import { Server, filterBy, goToCell, type WsClient } from "./server";

const server = new Server();
test.beforeAll(async () => server.start());
test.afterAll(async () => server.dispose());

/** Grant clipboard access (Chromium) and stand in for the system clipboard: what the app
 *  writes (text, and HTML through `navigator.clipboard.write`) is recorded instead of
 *  reaching the machine's clipboard (which other programs share), and a read from a menu
 *  (paste special) returns what a test put there with `setClipboard`, or is refused like a
 *  browser that does not let pages read the clipboard (`denyRead`). */
async function recordClipboard(page: Page) {
  if (page.context().browser()?.browserType().name() === "chromium") {
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"], { origin: server.url });
  }
  await page.addInitScript(() => {
    try { localStorage.setItem("alephgrid-welcome-done", "1"); } catch { /* */ }
    type Board = { __copied?: string; __copiedHtml?: string; __noRead?: boolean };
    const w = window as unknown as Board;
    navigator.clipboard.writeText = async (text: string) => { w.__copied = text; w.__copiedHtml = undefined; };
    navigator.clipboard.write = async (items: ClipboardItem[]) => {
      for (const item of items) {
        w.__copied = item.types.includes("text/plain") ? await (await item.getType("text/plain")).text() : "";
        w.__copiedHtml = item.types.includes("text/html") ? await (await item.getType("text/html")).text() : undefined;
      }
    };
    navigator.clipboard.read = async () => {
      if (w.__noRead) throw new DOMException("Read permission denied.", "NotAllowedError");
      const parts: Record<string, Blob> = { "text/plain": new Blob([w.__copied ?? ""], { type: "text/plain" }) };
      if (w.__copiedHtml) parts["text/html"] = new Blob([w.__copiedHtml], { type: "text/html" });
      return [new ClipboardItem(parts)];
    };
  });
}

const copied = (page: Page) => page.evaluate(() => (window as unknown as { __copied?: string }).__copied ?? "");
const copiedHtml = (page: Page) => page.evaluate(() => (window as unknown as { __copiedHtml?: string }).__copiedHtml ?? "");

/** What another app put on the clipboard, for paste special to read. */
async function setClipboard(page: Page, text: string, html?: string) {
  await page.evaluate(([text, html]) => {
    const w = window as unknown as { __copied?: string; __copiedHtml?: string };
    w.__copied = text; w.__copiedHtml = html || undefined;
  }, [text, html ?? ""] as const);
}

const denyRead = (page: Page) => page.evaluate(() => { (window as unknown as { __noRead: boolean }).__noRead = true; });

/** A paste event carrying `text` and, when given, `html` (what Mod+V delivers). The data is
 *  attached as the event's `clipboardData` property: Playwright's Firefox drops the data of
 *  script-made ClipboardEvents, and this way every browser gets the same event. */
async function paste(page: Page, text: string, html?: string) {
  await page.evaluate(([text, html]) => {
    const data = new DataTransfer();
    data.setData("text/plain", text);
    if (html) data.setData("text/html", html);
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", { value: data });
    document.querySelector(".grid-host")!.dispatchEvent(event);
  }, [text, html ?? ""] as const);
}

async function cells(ws: WsClient, sheet: number, rows: number, columns: number) {
  const block = await ws.call("sheet_fetch", { sheet, row_start: 0, row_count: rows, column_count: columns });
  const content = (r: number, c: number) => { const x = block.rows[r]?.[c]; return x ? x[2] ?? x[0] : ""; };
  const display = (r: number, c: number) => block.rows[r]?.[c]?.[0] ?? "";
  const style = (r: number, c: number) => (block.styles ?? []).find((s: { row: number; column: number }) => s.row === r && s.column === c)?.style ?? {};
  /** What a cell shows, what it holds (without the quote before text) and whether that is text. */
  const held = (r: number, c: number) => ({ shows: display(r, c), holds: content(r, c).replace(/^'/, ""), text: block.rows[r]?.[c]?.[1] === "left" });
  return { content, display, style, held };
}

/** A cell that holds exactly this text. */
const textCell = (text: string) => ({ shows: text, holds: text, text: true });

/** Go to `cell` with Mod+G, leaving the grid focused there, and wait until the page has read it: about what goes over a
 *  cell that nobody saw it asks first (unseen.spec.ts). */
async function go(page: Page, cell: string) {
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+g");
  const field = page.getByRole("dialog", { name: "Go to" }).getByLabel("Cell, range or name");
  await field.fill(cell);
  await field.press("Enter");
  await expect(page.locator(".cell-ref")).toHaveText(cell);
  await expect(page.locator(".grid-host [aria-selected=true][aria-colindex]")).toHaveAttribute("aria-label", new RegExp(`^${cell.split(":")[0]}(, [^:]+)?: (?!loading)`));
}

test("a filtered range copies and pastes only the rows it shows (Mod+A, Mod+C)", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Filtered copy"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [
    ["kind", "n"], ["x", "1"], ["y", "2"], ["x", "=B2+2"], ["y", "4"],
  ].flatMap((row, r) => row.map((value, c) => ({ row: r, column: c, value }))) });
  // Keep the "x" rows: rows 3 and 5 are hidden.
  expect(await ws.call("sheet_filter", { sheet: 0, area: { row: 0, column: 0, rows: 5, columns: 2 }, header: true, column: 0, keep: ["x"] })).toBe(2);
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  // Mod+A takes the whole block, hidden rows inside it included; the copy leaves them out.
  await page.keyboard.press("ControlOrMeta+a");
  await expect(page.locator(".cell-ref")).toHaveText("A1:B5");
  await page.keyboard.press("ControlOrMeta+c");
  await expect(page.locator(".toast").last()).toContainText("Copied 6 cells");
  await expect(page.locator(".toast").last()).toContainText("hidden rows left out");
  expect(await copied(page)).toBe("kind\tn\nx\t1\nx\t3");
  // Pasted at D1 the shown rows land next to each other; the formula moves with its cell.
  await go(page, "D1");
  await paste(page, await copied(page));
  await expect(page.locator(".cell-ref")).toHaveText("D1:E3");
  const got = await cells(ws, 0, 6, 5);
  expect([0, 1, 2, 3].map((r) => got.content(r, 3))).toEqual(["kind", "x", "x", ""]);
  expect(got.content(2, 4)).toBe("=E1+2");
  // A cut over hidden rows is refused and moves nothing.
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.press("ControlOrMeta+a");
  await expect(page.locator(".cell-ref")).toHaveText("A1:B5");
  await page.keyboard.press("ControlOrMeta+x");
  await go(page, "G1");
  await paste(page, await copied(page));
  await expect(page.locator(".grid-note")).toContainText("Nothing was moved: the cut cells include hidden rows or columns");
  expect((await cells(ws, 0, 1, 7)).content(0, 6)).toBe("");
  expect((await cells(ws, 0, 5, 2)).content(2, 0), "the hidden row stays where it was").toBe("y");
  ws.close();
});

test("dates copied together with a Table keep their day, their time and their format", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Dates beside"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "t", sql: "SELECT i AS n FROM range(2) r(i) ORDER BY i" });
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 1, column: 2, value: "2027-01-04" }, { row: 2, column: 2, value: "2027-01-04 15:30:20" }, { row: 1, column: 8, value: "=TEXT(G2,\"yyyy-mm-dd\")" }, { row: 2, column: 8, value: "=TEXT(G3,\"yyyy-mm-dd hh:mm:ss\")" }] });
  await ws.call("sheet_style", { sheet: 0, area: { row: 1, column: 2, rows: 2, columns: 1 }, style: { num_fmt: "d/m/yy" } });
  await page.goto(`${server.url}/w/${wb}`);
  await goToCell(page, "A2:C3");
  await page.keyboard.press("ControlOrMeta+c");
  await expect.poll(() => copied(page)).toContain("4/1/27");
  await goToCell(page, "E2");
  await paste(page, await copied(page), await copiedHtml(page));
  await expect.poll(async () => {
    const { rows } = await ws.call("sheet_fetch", { sheet: 0, row_start: 1, row_count: 2, column_count: 9 });
    return rows.map((r) => [r[6]?.[0], r[8]?.[0]]);
  }).toEqual([["4/1/27", "2027-01-04"], ["4/1/27", "2027-01-04 15:30:20"]]);
  ws.close();
});

test("a filtered table copies only the rows it shows", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Filtered table");
  await server.api(`/api/workbooks/${wb}/import?filename=people.csv`, { method: "POST", body: "name,amount\nAda,10\nLinus,-3\nGrace,7\nKen,-1\n" });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
  await filterBy(page, "amount", "is greater than or equal to", "0");
  await expect(page.locator(".footer")).toContainText("2 of 4 rows");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("ControlOrMeta+c");
  await expect.poll(() => copied(page)).toBe("Ada\t10\nGrace\t7");
});

// A filter is first seen through its event, and its own reply refreshes the sheet once more. The
// selection made before either arrives belongs to the person: nothing may pull it back. It is made in the
// rows as they are then. One made with the pointer is for the rows that were seen: when others are there,
// the cell that was pressed is selected and no more, and that is said. The next key is for that cell.
for (const [when, eventsToo] of [["the rows are shown but the filter's reply is late", false], ["nothing of the filter has arrived yet", true]] as const) for (const how of ["pointer", "keys"]) {
  const made = how === "keys" || !eventsToo;
  test(`a selection made with the ${how} while a filter runs ${made ? "stays" : "goes to the pressed cell and not over other rows"}: ${when}`, async ({ page }) => {
    await recordClipboard(page);
    const wb = await server.createWorkbook("Late filter");
    await server.api(`/api/workbooks/${wb}/import?filename=people.csv`, { method: "POST", body: "name,amount\nAda,10\nLinus,-3\nGrace,7\nKen,-1\n" });
    let filter: number | null = null, released = false;
    const late: (() => void)[] = [];
    await page.routeWebSocket(/\/ws\//, (route) => {
      const upstream = route.connectToServer();
      route.onMessage((m) => {
        const call = JSON.parse(String(m));
        if (call.op === "table_view_set") filter = call.id;
        upstream.send(m);
      });
      upstream.onMessage((m) => {
        if (filter !== null && !released && (eventsToo || JSON.parse(String(m)).id === filter)) late.push(() => route.send(m));
        else route.send(m);
      });
    });
    await page.goto(`${server.url}/w/${wb}`);
    await expect(page.getByRole("grid", { name: "Sheet people" })).toBeVisible();
    await expect(page.locator(".cell-ref")).toHaveText("A2");
    await filterBy(page, "amount", "is greater than or equal to", "0");
    if (!eventsToo) await expect(page.locator(".footer")).toContainText("2 of 4 rows");
    await expect.poll(() => late.length).toBeGreaterThan(0);
    await page.locator(".grid-host").focus();
    if (how === "keys") await page.keyboard.press("ControlOrMeta+a");
    else {
      const b = (await page.locator(".grid-host").boundingBox())!;
      // From the row that moves up to the one that stays.
      await page.mouse.move(b.x + 194, b.y + 84);
      await page.mouse.down();
      await page.mouse.move(b.x + 90, b.y + 60, { steps: 4 });
      await page.mouse.up();
    }
    await expect(page.locator(".busy")).toHaveText("Filtering…");
    released = true;
    for (const send of late) send();
    // The filter is done, and with it everything it does to the selection.
    await expect(page.locator(".busy")).toBeHidden();
    await expect(page.locator(".footer")).toContainText("2 of 4 rows");
    if (!made) {
      await expect(page.locator(".toast")).toContainText("The rows or columns moved before the click. Try again.");
      await expect(page.locator(".cell-ref")).toHaveText("B3");
      // Keys count again a second after the rows were drawn.
      await page.waitForTimeout(1100);
      await page.keyboard.press("ControlOrMeta+c");
      await expect.poll(() => copied(page)).toBe("7");
      return;
    }
    await expect(page.locator(".cell-ref")).toHaveText("A2:B3");
    await page.keyboard.press("ControlOrMeta+c");
    await expect.poll(() => copied(page)).toBe("Ada\t10\nGrace\t7");
  });
}

/** Hold back what the server answers to `op` from now on; `release` lets it through. */
async function holdAnswers(page: Page, op: string) {
  const ids = new Set<number>(), late: (() => void)[] = [];
  let holding = false;
  await page.routeWebSocket(/\/ws\//, (route) => {
    const upstream = route.connectToServer();
    route.onMessage((m) => {
      const call = JSON.parse(String(m));
      if (holding && call.op === op) ids.add(call.id);
      upstream.send(m);
    });
    upstream.onMessage((m) => { if (holding && ids.has(JSON.parse(String(m)).id)) late.push(() => route.send(m)); else route.send(m); });
  });
  return {
    start: () => { holding = true; },
    held: () => expect.poll(() => late.length).toBeGreaterThan(0),
    release: () => { holding = false; for (const send of late.splice(0)) send(); },
  };
}

test("a selection made while a new column is read stays", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Late column");
  await server.api(`/api/workbooks/${wb}/import?filename=people.csv`, { method: "POST", body: "name,amount\nAda,10\nLinus,-3\nGrace,7\n" });
  const answers = await holdAnswers(page, "sheets");
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A2");
  await page.getByRole("button", { name: "Add column" }).click();
  const dialog = page.getByRole("dialog", { name: "Add column" });
  await dialog.getByLabel("Name").fill("double");
  await dialog.getByRole("textbox", { name: /^Formula/ }).fill("=[@amount]*2");
  answers.start();
  await dialog.getByRole("button", { name: "Add column" }).click();
  await expect(dialog).toBeHidden();
  await answers.held();
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Shift+ArrowDown");
  await expect(page.locator(".cell-ref")).toHaveText("A3:A4");
  answers.release();
  // Once the new column can be copied, its refresh is over.
  await expect.poll(async () => {
    await page.keyboard.press("Shift+Space");
    await page.keyboard.press("ControlOrMeta+c");
    return copied(page);
  }).toContain("-6");
  await expect(page.locator(".cell-ref")).toContainText("A3:");
});

test("keys pressed while select-all waits for the server act on what it selects", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Late select-all"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: ["a", "b", "c", "d"].map((value, i) => ({ row: i >> 1, column: i % 2, value })) });
  const block = async () => { const got = await cells(ws, 0, 2, 2); return [0, 1].map((r) => [0, 1].map((c) => got.content(r, c)).join("")).join(); };
  const answers = await holdAnswers(page, "sheet_region");
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  const selectAll = async () => {
    await go(page, "A1");
    answers.start();
    await page.keyboard.press("ControlOrMeta+a");
  };
  await selectAll();
  await page.keyboard.press("ControlOrMeta+c");
  await answers.held();
  answers.release();
  await expect.poll(() => copied(page)).toBe("a\tb\nc\td");
  await expect(page.locator(".cell-ref")).toHaveText("A1:B2");
  // Going to another cell gives the select-all up, and the keys that were meant for it.
  await selectAll();
  await page.keyboard.press("Delete");
  await answers.held();
  await page.locator(".grid-host").click({ position: { x: 350, y: 150 } });
  await expect(page.locator(".cell-ref")).not.toHaveText("A1");
  const there = await page.locator(".cell-ref").innerText();
  answers.release();
  await page.keyboard.press("ArrowDown");
  await expect(page.locator(".cell-ref")).not.toHaveText(there);
  expect(await block()).toBe("ab,cd");
  // No answer: the keyboard comes back, and the Delete is dropped.
  await selectAll();
  await page.keyboard.press("Delete");
  await expect(page.locator(".grid-note")).toContainText("Select all took too long");
  answers.release();
  await page.keyboard.press("ArrowDown");
  await expect(page.locator(".cell-ref")).toHaveText("A2");
  expect(await block()).toBe("ab,cd");
  await selectAll();
  await page.keyboard.press("Delete");
  await answers.held();
  answers.release();
  await expect.poll(block).toBe(",");
  ws.close();
});

// Hand-written after the HTML a desktop spreadsheet puts on the clipboard: number formats
// and fonts in class rules (CSS-escaped), raw numbers in x:num, merged cells as colspan.
const CLASS_RULES_HTML = `<html xmlns="http://www.w3.org/TR/REC-html40">
<head><meta http-equiv=Content-Type content="text/html; charset=utf-8">
<style>
<!--table
	{mso-displayed-decimal-separator:"\\.";
	mso-displayed-thousand-separator:"\\,";}
td
	{padding-top:1px;
	color:black;
	font-size:11.0pt;
	font-weight:400;
	mso-number-format:General;}
.xl65
	{mso-number-format:"\\0022$\\0022\\#\\,\\#\\#0\\.00";
	font-weight:700;}
.xl66
	{mso-number-format:"0\\.00%";}
.xl67
	{mso-number-format:"yyyy\\\\-mm\\\\-dd";
	font-style:italic;
	color:#C00000;}
.xl68
	{mso-number-format:"\\@";
	background:yellow;
	mso-pattern:black none;}
-->
</style></head>
<body link="#0563C1" vlink="#954F72">
<table border=0 cellpadding=0 cellspacing=0 width=256 style='border-collapse:collapse;width:192pt'>
<!--StartFragment-->
 <tr height=20 style='height:15.0pt'>
  <td height=20 class=xl65 align=right style='height:15.0pt' x:num="1234.5">$1,234.50</td>
  <td class=xl66 align=right x:num="0.125">12.50%</td>
  <td class=xl67 align=right x:num="45306">2024-01-15</td>
  <td class=xl68>007</td>
 </tr>
 <tr height=20 style='height:15.0pt'>
  <td height=20 style='height:15.0pt'>Two<br>lines</td>
  <td colspan=2 style='mso-ignore:colspan'>merged</td>
  <td style='text-decoration:underline'>u</td>
 </tr>
<!--EndFragment-->
</table>
</body>
</html>`;
const CLASS_RULES_TEXT = "$1,234.50\t12.50%\t2024-01-15\t007\n\"Two\nlines\"\tmerged\t\tu\n";

// Hand-written after the HTML a web spreadsheet puts on the clipboard: inline styles, typed
// values and number formats as JSON attributes, formulas in R1C1.
const q = (o: unknown) => JSON.stringify(o).replace(/"/g, "&quot;");
const INLINE_HTML = `<meta charset="utf-8"><style type="text/css"><!--td {border: 1px solid #cccccc;}br {mso-data-placement:same-cell;}--></style>`
  + `<table xmlns="http://www.w3.org/1999/xhtml" cellspacing="0" cellpadding="0" dir="ltr" border="1" style="table-layout:fixed;font-size:10pt;font-family:Arial;width:0px;border-collapse:collapse;border:none" data-sheets-root="1">`
  + `<colgroup><col width="100"/><col width="100"/><col width="100"/></colgroup><tbody>`
  + `<tr style="height:21px;"><td style="overflow:hidden;padding:2px 3px 2px 3px;vertical-align:bottom;font-weight:bold;color:#0000ff;" data-sheets-value="${q({ 1: 2, 2: "007" })}">007</td>`
  + `<td style="overflow:hidden;padding:2px 3px 2px 3px;vertical-align:bottom;background-color:#ffff00;text-align:right;" data-sheets-value="${q({ 1: 3, 3: 0.25 })}" data-sheets-numberformat="${q({ 1: 3, 2: "0%", 3: 1 })}">25%</td>`
  + `<td style="overflow:hidden;padding:2px 3px 2px 3px;vertical-align:bottom;text-align:right;" data-sheets-value="${q({ 1: 3, 3: 42 })}" data-sheets-formula="=R[0]C[-1]*168">42</td></tr>`
  + `<tr style="height:21px;"><td style="overflow:hidden;padding:2px 3px 2px 3px;vertical-align:bottom;font-style:italic;" data-sheets-value="${q({ 1: 4, 4: 1 })}">TRUE</td>`
  + `<td style="overflow:hidden;padding:2px 3px 2px 3px;vertical-align:bottom;" data-sheets-value="${q({ 1: 2, 2: "=not a formula" })}">=not a formula</td><td></td></tr>`
  + `</tbody></table>`;
const INLINE_TEXT = "007\t25%\t42\nTRUE\t=not a formula\t";

test("cells copied in other spreadsheets paste with their values and formats", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Formatted paste"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 1, column: 2, value: "old" }] });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");

  // Class rules and x:num.
  await go(page, "A1");
  await paste(page, CLASS_RULES_TEXT, CLASS_RULES_HTML);
  await expect(page.locator(".cell-ref")).toHaveText("A1:D2");
  let got = await cells(ws, 0, 2, 4);
  expect([got.display(0, 0), got.content(0, 0)]).toEqual(["$1,234.50", "1234.5"]);
  expect(got.style(0, 0)).toMatchObject({ b: true, num_fmt: "\"$\"#,##0.00" });
  expect([got.display(0, 1), got.content(0, 1)]).toEqual(["12.50%", "0.125"]);
  expect(got.display(0, 2)).toBe("2024-01-15");
  expect(got.style(0, 2)).toMatchObject({ i: true, color: "#C00000" });
  // Text that would read as a number keeps its quote prefix in its input, so editing it
  // again keeps it text.
  expect([got.display(0, 3), got.content(0, 3)]).toEqual(["007", "'007"]);
  expect(got.style(0, 3)).toMatchObject({ fill: "#FFFF00" });
  expect(got.display(1, 0)).toBe("Two\nlines");
  expect(got.style(1, 0)).toEqual({});
  expect([got.display(1, 1), got.display(1, 2)]).toEqual(["merged", ""]);
  expect(got.style(1, 3)).toMatchObject({ u: true });
  // One undo step takes it all back, the old value included.
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await cells(ws, 0, 2, 4)).display(1, 2)).toBe("old");
  expect((await cells(ws, 0, 1, 1)).content(0, 0)).toBe("");

  // Inline styles and typed JSON values, at B5.
  await go(page, "B5");
  await paste(page, INLINE_TEXT, INLINE_HTML);
  await expect(page.locator(".cell-ref")).toHaveText("B5:D6");
  got = await cells(ws, 0, 6, 4);
  expect([got.display(4, 1), got.content(4, 1)]).toEqual(["007", "'007"]);
  expect(got.style(4, 1)).toMatchObject({ b: true, color: "#0000FF" });
  expect([got.display(4, 2), got.content(4, 2)]).toEqual(["25%", "0.25"]);
  expect(got.style(4, 2)).toMatchObject({ fill: "#FFFF00", num_fmt: "0%" });
  // Its formula reads only the pasted cells, so it comes along.
  expect([got.content(4, 3), got.display(4, 3)]).toEqual(["=C5*168", "42"]);
  expect(got.display(5, 1)).toBe("TRUE");
  expect(got.style(5, 1)).toMatchObject({ i: true });
  expect(got.display(5, 2)).toBe("=not a formula");

  // Pasted HTML never runs and never reaches the page; only the cell text is kept.
  await go(page, "A8");
  await paste(page, "a\tb", `<table><tr><td><img src="x" onerror="window.__ran=1">a</td><td><script>window.__ran=2</script>b<style>td{}</style></td></tr></table>`);
  await expect.poll(async () => (await cells(ws, 0, 8, 2)).display(7, 1)).toBe("b");
  expect((await cells(ws, 0, 8, 2)).display(7, 0)).toBe("a");
  expect(await page.evaluate(() => (window as unknown as { __ran?: number }).__ran)).toBeUndefined();
  expect(await page.locator('img[src="x"]').count()).toBe(0);

  // Larger than the edit limit (1,000,000 cells here): refused before anything is sent.
  await go(page, "A12");
  await paste(page, "big", `<table><tr><td colspan=1000 rowspan=1000>big</td><td>one more</td></tr></table>`);
  await expect(page.locator(".grid-note")).toContainText("Nothing was pasted: that is more than 1,000,000 cells");
  expect((await cells(ws, 0, 12, 1)).content(11, 0)).toBe("");

  // HTML without a table: the tab-separated text is pasted.
  await go(page, "A10");
  await paste(page, "7\t8", "<p>7 8</p>");
  await expect.poll(async () => (await cells(ws, 0, 10, 2)).content(9, 1)).toBe("8");
  ws.close();
});

test("HTML pasted into a table keeps its raw values", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Table paste"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "t", sql: "SELECT 'a' AS label, 1.0::DOUBLE AS amount" });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("grid", { name: "Sheet t" })).toBeVisible();
  await page.locator(".grid-host").focus();
  // The person has seen what it goes over: the page does not ask.
  await expect(page.locator(".formula-input")).toHaveValue("a");
  // The displayed "$1,234.50" would not fit a number column; its raw 1234.5 does.
  await paste(page, "b\t$1,234.50", `<table><tr><td>b</td><td class=xl65 x:num="1234.5" style="font-weight:700">$1,234.50</td></tr></table>`);
  await expect.poll(async () => (await ws.call("query", { sql: "SELECT label, amount FROM t" })).rows).toEqual([["b", 1234.5]]);
  ws.close();
});

// A slow server (CI) can answer with a table's records after the grid is already shown and
// focused. A paste made then waits for the table's columns instead of pasting nothing, and a
// paste that reaches no editable cell says so instead of reporting "Pasted 0 cells".
test("a paste while the table is still opening waits for it; a paste with nowhere to go says so", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Opening paste"), ws = await server.connect(wb);
  // An empty record: over a full one that nobody saw the page asks first (unseen.spec.ts).
  await ws.call("create_table_from_query", { name: "t", sql: "SELECT NULL::VARCHAR AS label, NULL::DOUBLE AS amount" });
  await ws.call("add_formula_column", { table: "t", name: "twice", formula: "amount * 2" });
  // Hold the records of the Table until the paste has been made.
  let release!: () => void;
  const released = new Promise<void>((r) => (release = r));
  const openIds = new Set<number>();
  await page.routeWebSocket(/\/ws\//, (route) => {
    const srv = route.connectToServer();
    route.onMessage((m) => {
      try { const f = JSON.parse(String(m)); if (f.op === "sheet_table_fetch") openIds.add(f.id); } catch { /* */ }
      srv.send(m);
    });
    srv.onMessage(async (m) => {
      try { const f = JSON.parse(String(m)); if (openIds.has(f.id)) await released; } catch { /* */ }
      route.send(m);
    });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("grid", { name: "Sheet t" })).toBeVisible();
  await expect.poll(() => openIds.size).toBeGreaterThan(0);
  await page.locator(".grid-host").focus();
  await paste(page, "b\t2");
  release();
  await expect.poll(async () => (await ws.call("query", { sql: "SELECT label, amount FROM t" })).rows).toEqual([["b", 2]]);
  await expect(page.locator(".toast").last()).toContainText("Pasted 2 cells");

  // Over the formula column (C): nothing is sent, and the note says why.
  await go(page, "C2");
  await paste(page, "9\t9");
  await expect(page.locator(".grid-note")).toContainText("Nothing was pasted. twice is a formula column.");
  expect((await ws.call("query", { sql: "SELECT label, amount FROM t" })).rows).toEqual([["b", 2]]);
  ws.close();
});

// A slow server (CI) can answer a paste after the user has already moved to another cell.
// The reply then leaves the selection where the user put it instead of pulling it back to
// the pasted cells: for cells from another app and for cells copied in the workbook.
test("a paste answered after the user moved on keeps the user's selection", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Late paste"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "p" }, { row: 0, column: 1, value: "q" }] });
  // Hold the server's answers to pastes until released.
  let release!: () => void;
  let released = new Promise<void>((r) => (release = r));
  const pasteIds = new Set<number>();
  await page.routeWebSocket(/\/ws\//, (route) => {
    const srv = route.connectToServer();
    route.onMessage((m) => {
      try { const f = JSON.parse(String(m)); if (f.op === "sheet_paste" || f.op === "sheet_paste_cells") pasteIds.add(f.id); } catch { /* */ }
      srv.send(m);
    });
    srv.onMessage(async (m) => {
      try { const f = JSON.parse(String(m)); if (pasteIds.has(f.id)) await released; } catch { /* */ }
      route.send(m);
    });
  });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.getByRole("tab", { name: /Data/ })).toHaveAttribute("aria-selected", "true");

  // From another app, pasted at A3; the user goes to D5 before the answer.
  await go(page, "A3");
  await paste(page, "x\ty");
  await expect.poll(() => pasteIds.size).toBe(1);
  await go(page, "D5");
  release();
  await expect(page.locator(".toast").last()).toContainText("Pasted 2 cells");
  await expect(page.locator(".cell-ref")).toHaveText("D5");
  expect((await cells(ws, 0, 3, 2)).content(2, 1)).toBe("y");

  // Copied in the workbook (A1:B1), pasted at A6; the user goes to E2 before the answer.
  released = new Promise<void>((r) => (release = r));
  await go(page, "A1");
  await page.keyboard.press("Shift+ArrowRight");
  await page.keyboard.press("ControlOrMeta+c");
  await expect(page.locator(".toast").last()).toContainText("Copied 2 cells");
  await go(page, "A6");
  await paste(page, await page.evaluate(() => (window as unknown as { __copied?: string }).__copied ?? ""));
  await expect.poll(() => pasteIds.size).toBe(2);
  await go(page, "E2");
  release();
  await expect.poll(async () => (await cells(ws, 0, 6, 2)).content(5, 1)).toBe("q");
  await expect(page.locator(".toast").last()).toContainText("Pasted 2 cells");
  await expect(page.locator(".cell-ref")).toHaveText("E2");

  // Without moving, the pasted cells are selected as before.
  await go(page, "A8");
  await paste(page, "m\tn");
  await expect(page.locator(".cell-ref")).toHaveText("A8:B8");
  ws.close();
});

test("cells copy between sheets, and from a table into a sheet with their types", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Between sheets"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_create", { name: "Other" });
  // B1 mixes relative, absolute, mixed and qualified references.
  await ws.call("sheet_set", { sheet: 0, inputs: [
    { row: 0, column: 0, value: "2" }, { row: 0, column: 1, value: "=A1*10+$A$1+A$1+$A1+Data!A1+Other!A1" },
  ] });
  await ws.call("sheet_set", { sheet: 1, inputs: [{ row: 0, column: 0, value: "5" }, { row: 1, column: 0, value: "7" }] });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^Data/ }).click();
  await go(page, "B1");
  await page.keyboard.press("ControlOrMeta+c");
  await expect(page.locator(".toast").last()).toContainText(/Copied 1 cell\.$/);
  // Pasted on Other at B2: unqualified references are relative to Other, `$` parts stay,
  // references naming a sheet keep naming it, as in other spreadsheets.
  await page.getByRole("tab", { name: /^Other/ }).click();
  await go(page, "B2");
  await paste(page, await copied(page));
  await expect.poll(async () => (await cells(ws, 1, 2, 2)).content(1, 1)).toBe("=A2*10+$A$1+A$1+$A2+Data!A2+Other!A2");
  // =7*10+5+5+7+0+7
  expect((await cells(ws, 1, 2, 2)).display(1, 1)).toBe("94");
  // One undo step, redo, and it is still there after reopening.
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await cells(ws, 1, 2, 2)).content(1, 1)).toBe("");
  await page.keyboard.press("ControlOrMeta+Shift+z");
  await expect.poll(async () => (await cells(ws, 1, 2, 2)).display(1, 1)).toBe("94");
  await page.reload();
  await page.getByRole("tab", { name: /^Other/ }).click();
  await expect.poll(async () => (await cells(ws, 1, 2, 2)).content(1, 1)).toBe("=A2*10+$A$1+A$1+$A2+Data!A2+Other!A2");

  // From a table: text stays text (leading zeros), numbers stay numbers.
  await ws.call("create_table_from_query", { name: "codes", sql: "SELECT '007' AS code, 12 AS n UNION ALL SELECT '010', 3" });
  await page.reload();
  await page.getByRole("tab", { name: /codes$/ }).click();
  await expect(page.getByRole("grid", { name: "Sheet codes" })).toBeVisible();
  await expect(page.locator(".formula-input")).toHaveValue("007");
  // Once: a second Mod+A takes the header with it.
  await page.locator(".grid-host").focus();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("ControlOrMeta+c");
  await expect.poll(() => copied(page)).toBe("007\t12\n010\t3");
  await page.getByRole("tab", { name: /^Other/ }).click();
  await go(page, "D4");
  await paste(page, await copied(page));
  await expect.poll(async () => (await cells(ws, 1, 5, 5)).display(3, 3)).toBe("007");
  const got = await cells(ws, 1, 5, 5);
  // The text cells' inputs keep their quote prefix, so editing them again keeps them text.
  expect([got.content(3, 3), got.content(4, 3), got.content(3, 4), got.content(4, 4)]).toEqual(["'007", "'010", "12", "3"]);
  ws.close();
});

test("copying sheet cells writes an HTML table with raw values and formats; cell text is escaped", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Copy out"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [
    { row: 0, column: 0, value: "1234.5" }, { row: 0, column: 1, value: "<script>window.__ran=1</script>" },
    { row: 1, column: 0, value: `say "hi" & bye` }, { row: 1, column: 1, value: "'007" },
    { row: 2, column: 0, value: "=A1*2" }, { row: 2, column: 1, value: "TRUE" },
  ] });
  await ws.call("sheet_style", { sheet: 0, area: { row: 0, column: 0, rows: 1, columns: 1 }, style: { b: true, num_fmt: "#,##0.00" } });
  await ws.call("sheet_style", { sheet: 0, area: { row: 0, column: 1, rows: 1, columns: 1 }, style: { i: true, u: true, s: true, color: "#FF0000" } });
  await ws.call("sheet_style", { sheet: 0, area: { row: 1, column: 0, rows: 1, columns: 1 }, style: { fill: "#FFFF00" } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  await page.keyboard.press("Shift+ArrowRight"); await page.keyboard.press("Shift+ArrowDown"); await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("ControlOrMeta+c");
  await expect(page.locator(".toast").last()).toContainText("Copied 6 cells");
  // The text is the displayed values, as before.
  expect(await copied(page)).toBe(`1,234.50\t<script>window.__ran=1</script>\n"say ""hi"" & bye"\t007\n2469\tTRUE`);
  const html = await copiedHtml(page);
  // Every value is escaped: no markup from a cell, no attribute broken out of.
  expect(html).not.toContain("<script");
  expect(html).toContain("&lt;script&gt;window.__ran=1&lt;/script&gt;");
  expect(html).toContain("say \"hi\" &amp; bye");
  const parsed = await page.evaluate((html) => {
    const doc = new DOMParser().parseFromString(html, "text/html");
    return {
      scripts: doc.querySelectorAll("script").length,
      cells: [...doc.querySelectorAll("tr")].map((tr) => [...tr.querySelectorAll("td")].map((td) => ({
        text: td.textContent, value: td.getAttribute("data-sheets-value"), num: td.getAttribute("x:num"),
        bool: td.getAttribute("x:bool"), style: td.getAttribute("style") ?? "",
      }))),
    };
  }, html);
  expect(parsed.scripts).toBe(0);
  const [[a1, b1], [a2, b2], [a3, b3]] = parsed.cells;
  expect([a1.text, a1.value, a1.num]).toEqual(["1,234.50", '{"1":3,"3":1234.5}', "1234.5"]);
  expect(a1.style).toContain("font-weight:bold");
  expect(a1.style).toContain('mso-number-format:"#,##0.00"');
  expect(b1.text).toBe("<script>window.__ran=1</script>");
  expect(b1.style).toContain("font-style:italic");
  expect(b1.style).toContain("text-decoration:underline line-through");
  expect(b1.style).toContain("color:#FF0000");
  expect([a2.text, a2.value]).toEqual([`say "hi" & bye`, JSON.stringify({ 1: 2, 2: `say "hi" & bye` })]);
  expect(a2.style).toContain("background-color:#FFFF00");
  expect([b2.text, b2.value]).toEqual(["007", '{"1":2,"2":"007"}']);
  expect(b2.style).toContain('mso-number-format:"@"');
  expect([a3.text, a3.value, a3.num]).toEqual(["2469", '{"1":3,"3":2469}', "2469"]);
  expect([b3.text, b3.bool]).toEqual(["TRUE", "TRUE"]);
  expect(await page.evaluate(() => (window as unknown as { __ran?: number }).__ran)).toBeUndefined();

  // Pasted into another workbook (as another app would get it), values and formats survive.
  const wb2 = await server.createWorkbook("Copy in"), ws2 = await server.connect(wb2);
  await ws2.call("sheet_create", { name: "In" });
  const text = await copied(page);
  await page.goto(`${server.url}/w/${wb2}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  await paste(page, text, html);
  await expect.poll(async () => (await cells(ws2, 0, 3, 2)).content(2, 1)).toBe("TRUE");
  const got = await cells(ws2, 0, 3, 2);
  expect([got.display(0, 0), got.content(0, 0)]).toEqual(["1,234.50", "1234.5"]);
  expect(got.style(0, 0)).toMatchObject({ b: true, num_fmt: "#,##0.00" });
  expect(got.content(0, 1)).toBe("<script>window.__ran=1</script>");
  expect(got.style(0, 1)).toMatchObject({ i: true, u: true, s: true, color: "#FF0000" });
  expect(got.content(1, 0)).toBe(`say "hi" & bye`);
  expect(got.style(1, 0)).toMatchObject({ fill: "#FFFF00" });
  expect([got.display(1, 1), got.content(1, 1)]).toEqual(["007", "'007"]);
  expect(got.content(2, 0)).toBe("2469");
  ws.close(); ws2.close();
});

// Cells as a spreadsheet that writes formulas into its clipboard HTML puts them there: typed
// values, and each formula in R1C1 notation relative to its own cell (written by hand).
const FORMULA_TEXT = "6\n99";
const FORMULA_HTML = `<meta charset="utf-8"><table data-sheets-root="1"><tbody>`
  + `<tr><td data-sheets-value='{"1":3,"3":6}' data-sheets-formula="=R[0]C[-1]*2">6</td></tr>`
  + `<tr><td data-sheets-value='{"1":3,"3":99}' data-sheets-formula="=STOCKQUOTE(&quot;X&quot;)" style="font-weight:bold">99</td></tr>`
  + `</tbody></table>`;

test("formulas from other spreadsheets: Mod+V pastes their values, paste special takes the formulas", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Formulas in"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "3" }, { row: 1, column: 0, value: "4" }] });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  // Mod+V at B1: values (and formats); the toast says where the formulas are.
  await go(page, "B1");
  await paste(page, FORMULA_TEXT, FORMULA_HTML);
  await expect.poll(async () => (await cells(ws, 0, 2, 2)).content(1, 1)).toBe("99");
  expect((await cells(ws, 0, 2, 2)).content(0, 1)).toBe("6");
  await expect(page.locator(".toast").last()).toContainText("Paste special → Formulas");
  // Paste special → Formulas at C1: R[0]C[-1] is the cell to the left of C1. The formula
  // calling a function Alephgrid lacks pastes as its value.
  await setClipboard(page, FORMULA_TEXT, FORMULA_HTML);
  await go(page, "C1");
  await page.keyboard.press("ControlOrMeta+Alt+v");
  await page.getByRole("menu", { name: "Paste special" }).getByRole("menuitem", { name: "Formulas (no formats)" }).click();
  await expect.poll(async () => (await cells(ws, 0, 2, 3)).content(0, 2)).toBe("=B1*2");
  let got = await cells(ws, 0, 2, 3);
  expect(got.display(0, 2)).toBe("12");
  expect(got.content(1, 2)).toBe("99");
  expect(got.style(1, 2)).toEqual({});
  // One undo step.
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await cells(ws, 0, 2, 3)).content(0, 2)).toBe("");
  // Plain text starting with = is entered as if it was typed; what is no formula stays text.
  await go(page, "D1");
  await paste(page, "=1+2\t+1-555-0100\t====");
  await expect.poll(async () => (await cells(ws, 0, 1, 6)).content(0, 3)).toBe("=1+2");
  got = await cells(ws, 0, 1, 6);
  expect([got.display(0, 3), got.display(0, 4), got.display(0, 5)]).toEqual(["3", "+1-555-0100", "===="]);
  // One undo step.
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await cells(ws, 0, 1, 6)).content(0, 3)).toBe("");
  ws.close();
});

test("paste special works on text and HTML from other apps", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Special from apps"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "3" }, { row: 2, column: 0, value: "keep" }] });
  await ws.call("sheet_style", { sheet: 0, area: { row: 2, column: 0, rows: 1, columns: 1 }, style: { i: true } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  const special = async (cell: string, item: string) => {
    await go(page, cell);
    await page.keyboard.press("ControlOrMeta+Alt+v");
    await page.getByRole("menu", { name: "Paste special" }).getByRole("menuitem", { name: item, exact: true }).click();
  };
  // Tab-separated text, values transposed at E1.
  await setClipboard(page, "1\t2");
  await special("E1", "Values only, transposed");
  await expect.poll(async () => (await cells(ws, 0, 2, 5)).content(1, 4)).toBe("2");
  expect((await cells(ws, 0, 2, 5)).content(0, 4)).toBe("1");
  // HTML, formats only, on A1: the value stays, the bold arrives.
  await setClipboard(page, "x", `<table><tr><td style="font-weight:bold">x</td></tr></table>`);
  await special("A1", "Formats only");
  await expect.poll(async () => (await cells(ws, 0, 1, 1)).style(0, 0)).toMatchObject({ b: true });
  expect((await cells(ws, 0, 1, 1)).content(0, 0)).toBe("3");
  // HTML, values only, on A3: the value arrives, the italic stays, no bold.
  await special("A3", "Values only");
  await expect.poll(async () => (await cells(ws, 0, 3, 1)).content(2, 0)).toBe("x");
  expect((await cells(ws, 0, 3, 1)).style(2, 0)).toEqual({ i: true });
  // Text has no formats: refused at the cell, nothing changed.
  await setClipboard(page, "y");
  await special("A3", "Formats only");
  await expect(page.locator(".grid-note")).toContainText("plain text, which has no formats");
  expect((await cells(ws, 0, 3, 1)).content(2, 0)).toBe("x");
  // A browser that will not let the page read the clipboard: the next Mod+V pastes as chosen.
  await denyRead(page);
  await special("B1", "Values only");
  await expect(page.locator(".grid-note")).toContainText(/Press (⌘V|Ctrl\+V) to paste values only/);
  await paste(page, "z", `<table><tr><td style="font-weight:bold">z</td></tr></table>`);
  await expect.poll(async () => (await cells(ws, 0, 1, 2)).content(0, 1)).toBe("z");
  expect((await cells(ws, 0, 1, 2)).style(0, 1)).toEqual({});
  await expect(page.locator(".grid-note")).toHaveCount(0);
  ws.close();
});

test("a cut pasted on another sheet moves the cells and the formulas that read them, as one undo step", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Cross-sheet move"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_create", { name: "Other" });
  await ws.call("sheet_set", { sheet: 0, inputs: [
    { row: 0, column: 0, value: "5" }, { row: 1, column: 0, value: "=A1*2" }, { row: 0, column: 1, value: "=A1+A2" },
  ] });
  await page.goto(`${server.url}/w/${wb}`);
  await page.getByRole("tab", { name: /^Data/ }).click();
  await go(page, "A1");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("ControlOrMeta+x");
  await expect(page.locator(".toast").last()).toContainText("Cut.");
  await page.getByRole("tab", { name: /^Other/ }).click();
  await go(page, "D6");
  await paste(page, await copied(page));
  await expect.poll(async () => (await cells(ws, 1, 7, 4)).content(6, 3)).toBe("=D6*2");
  expect((await cells(ws, 1, 7, 4)).content(5, 3)).toBe("5");
  let data = await cells(ws, 0, 2, 2);
  expect([data.content(0, 0), data.content(1, 0)]).toEqual(["", ""]);
  expect([data.content(0, 1), data.display(0, 1)]).toEqual(["=Other!D6+Other!D7", "15"]);
  // One undo step puts everything back on Data.
  await page.keyboard.press("ControlOrMeta+z");
  await expect.poll(async () => (await cells(ws, 0, 2, 2)).content(0, 0)).toBe("5");
  data = await cells(ws, 0, 2, 2);
  expect([data.content(1, 0), data.content(0, 1)]).toEqual(["=A1*2", "=A1+A2"]);
  expect((await cells(ws, 1, 7, 4)).content(5, 3)).toBe("");
  ws.close();
});

test("refused pastes and cuts change nothing and say why at the cell", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Refusals"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [
    { row: 0, column: 0, value: "keep" }, { row: 0, column: 1, value: "yes" }, { row: 1, column: 0, value: "a2" }, { row: 2, column: 0, value: "a3" },
  ] });
  await ws.call("set_sheet_rules", { sheet: 0, rules: { colors: [], validations: [{ area: { row: 0, column: 1, rows: 5, columns: 1 }, list: ["yes", "no"] }] } });
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  const unchanged = async () => {
    const got = await cells(ws, 0, 3, 3);
    expect([got.content(0, 0), got.content(0, 1), got.content(1, 0), got.content(2, 0), got.content(0, 2)]).toEqual(["keep", "yes", "a2", "a3", ""]);
  };
  // Invalid: B2 does not allow "maybe"; the valid cells are not pasted either.
  await go(page, "A1");
  await paste(page, "new\tno\nnew\tmaybe");
  await expect(page.locator(".grid-note")).toContainText("Nothing was pasted: B2");
  await unchanged();
  // Oversized: more cells than one edit takes, refused before anything is sent.
  await page.keyboard.press("Escape");
  await expect(page.locator(".grid-note")).toHaveCount(0);
  await paste(page, Array.from({ length: 1001 }, () => "1\t".repeat(999) + "1").join("\n"));
  await expect(page.locator(".grid-note")).toContainText("more than 1,000,000 cells");
  await unchanged();
  // A refused cut: row 2, hidden inside the cut range, cannot move unseen; the source stays.
  await ws.call("sheet_set_hidden", { sheet: 0, axis: "rows", start: 1, count: 1, hidden: true });
  await page.reload();
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await go(page, "A1:A3");
  await page.keyboard.press("ControlOrMeta+x");
  await expect(page.locator(".toast").last()).toContainText("Cut.");
  await go(page, "C1");
  await paste(page, await copied(page));
  await expect(page.locator(".grid-note")).toContainText("hidden rows or columns");
  await unchanged();
  ws.close();
});

test("cells that were cut and that somebody else moved since are not moved to another place; cut again they are", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Moved after the cut"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: ["Rent", "Food", "Gas", "Water"].map((value, row) => ({ row, column: 0, value })) });
  const selected = page.locator("[role=gridcell][aria-selected=true]");
  const cut = async () => { await page.keyboard.press("ControlOrMeta+x"); await expect(page.locator(".toast", { hasText: "Cut." })).toBeVisible(); };
  /** What is in column A, and in D1. */
  const now = async () => { const got = await cells(ws, 0, 5, 4); return [[0, 1, 2, 3, 4].map((r) => got.display(r, 0)), got.display(0, 3)]; };
  await page.goto(`${server.url}/w/${wb}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await go(page, "A3");
  await expect(selected).toHaveAttribute("aria-label", "A3: Gas");
  await cut();
  await ws.call("sheet_insert_rows", { sheet: 0, at: 1, count: 1 });
  // The page has read it: Food is where Gas was.
  await expect(selected).toHaveAttribute("aria-label", "A3: Food");
  await go(page, "D1");
  await paste(page, await copied(page));
  await expect(page.locator(".grid-note")).toContainText("Nothing was moved: rows, columns or cells of the sheet were");
  expect(await now()).toEqual([["Rent", "", "Food", "Gas", "Water"], ""]);
  await go(page, "A4");
  await expect(selected).toHaveAttribute("aria-label", "A4: Gas");
  await cut();
  await go(page, "D1");
  await paste(page, await copied(page));
  await expect.poll(now).toEqual([["Rent", "", "Food", "", "Water"], "Gas"]);
  ws.close();
});

test("a viewer's paste and cut change nothing and say why at the cell", async ({ browser }) => {
  // A server with accounts: an administrator, and a viewer of the workbook's space.
  const accounts = new Server(["--auth", "accounts"]);
  await accounts.start();
  try {
    const adminContext = await browser.newContext(), viewerContext = await browser.newContext();
    const url = accounts.url;
    // Requests made with a session cookie must say they come from the server's own pages.
    const headers = { Origin: url, "X-Alephgrid-CSRF": "1" };
    const post = async (ctx: typeof adminContext, path: string, data: unknown) => {
      const r = await ctx.request.post(`${url}${path}`, { data, headers });
      expect(r.ok(), `${path}: ${r.status()} ${await r.text()}`).toBe(true);
      return r.json();
    };
    const code = /setup code (\S+)/.exec(accounts.output)?.[1];
    expect(code, accounts.output).toBeTruthy();
    await post(adminContext, "/api/auth/setup", { code, email: "ada@example.com", name: "Ada", password: "correct horse battery" });
    const [space] = await (await adminContext.request.get(`${url}/api/spaces`)).json();
    const wb = (await post(adminContext, "/api/workbooks", { name: "Viewer book", space: space.id })).id;
    const invite = await post(adminContext, `/api/orgs/${space.org_id}/invites`, { email: "vera@example.com", space: space.id, space_role: "viewer" });
    await post(viewerContext, "/api/invites/accept", { code: invite.code, name: "Vera", password: "a long enough password" });
    // The administrator's session makes the sheet and reads it back.
    const adminPage = await adminContext.newPage();
    await adminPage.goto(url);
    const op = (name: string, params: Record<string, unknown> = {}) => adminPage.evaluate(async ({ wb, name, params }) => new Promise<any>((ok, fail) => {
      const ws = new WebSocket(`ws://${location.host}/ws/${wb}`);
      ws.onmessage = (m) => {
        const msg = JSON.parse(String(m.data));
        if (msg.event === "hello") ws.send(JSON.stringify({ id: 1, op: name, ...params }));
        else if (msg.id === 1) { ws.close(); msg.ok ? ok(msg.result) : fail(new Error(msg.error)); }
      };
      ws.onerror = () => fail(new Error("websocket failed"));
    }), { wb, name, params });
    await op("sheet_create", { name: "Data" });
    await op("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "keep" }, { row: 1, column: 0, value: "a2" }] });
    const shown = async () => {
      const block = await op("sheet_fetch", { sheet: 0, row_start: 0, row_count: 3, column_count: 3 });
      return [0, 1, 2].map((r) => [0, 1, 2].map((c) => block.rows[r]?.[c]?.[0] ?? ""));
    };
    const before = [["keep", "", ""], ["a2", "", ""], ["", "", ""]];
    expect(await shown()).toEqual(before);

    const page = await viewerContext.newPage();
    await recordClipboard(page);
    await page.goto(`${url}/w/${wb}`);
    await expect(page.locator(".cell-ref")).toHaveText("A1");
    await page.locator(".grid-host").focus();
    await paste(page, "new\tcells\nmore\tcells", `<table><tr><td style="font-weight:bold">new</td></tr></table>`);
    await expect(page.locator(".lock-popover")).toContainText("You can only view this workbook");
    await expect(page.locator(".lock-popover")).toContainText("Nothing was pasted.");
    expect(await shown()).toEqual(before);
    await page.keyboard.press("Escape");
    await page.keyboard.press("Shift+ArrowDown");
    await page.keyboard.press("ControlOrMeta+x");
    await expect(page.locator(".lock-popover")).toContainText("You can only view this workbook");
    await expect(page.locator(".lock-popover")).toContainText("Nothing was cut.");
    expect(await shown()).toEqual(before);
    await adminContext.close();
    await viewerContext.close();
  } finally {
    await accounts.dispose();
  }
});

/** Paste what was copied, with Mod+V or with Paste special. */
async function pasteBy(page: Page, way: "Mod+V" | "Values only") {
  if (way === "Mod+V") { await paste(page, await copied(page), await copiedHtml(page)); return; }
  await page.keyboard.press("ControlOrMeta+Alt+v");
  await page.getByRole("menu", { name: "Paste special" }).getByRole("menuitem", { name: way, exact: true }).click();
}

/** Copy these cells of the sheet of a Table. */
async function copyFromTable(page: Page, table: string, range: string, holds: string) {
  await page.getByRole("tab", { name: new RegExp(`${table}$`) }).click();
  await expect(page.getByRole("grid", { name: `Sheet ${table}` })).toBeVisible();
  await goToCell(page, range);
  await expect(page.locator(".cell-ref")).toHaveText(range);
  await page.keyboard.press("ControlOrMeta+c");
  await expect.poll(() => copied(page)).toContain(holds);
}

const FOUR_DATES = "SELECT DATE '2026-12-01' AS day, i AS orders FROM range(4) r(i) ORDER BY i";
/** Counted, the last one, whether it is a number, and the sum of the numbers beside the dates. */
const OVER_DATES = [`=COUNTIFS(A1:A4,">=2026-12-01")`, "=MAX(A1:A4)", "=ISNUMBER(A1)", "=SUM(B1:B4)"].map((value, i) => ({ row: 0, column: 6 + i, value }));
const overDates = async (ws: WsClient) => { const got = await cells(ws, 0, 1, 10); return [6, 7, 8, 9].map((c) => got.display(0, c)); };

for (const way of ["Mod+V", "Values only"] as const) {
  test(`issue_226: dates copied from a Table are dates in a sheet (${way})`, async ({ page }) => {
    await recordClipboard(page);
    const wb = await server.createWorkbook("Dates from a table"), ws = await server.connect(wb);
    await ws.call("sheet_create", { name: "Data" });
    await ws.call("sheet_set", { sheet: 0, inputs: OVER_DATES });
    await ws.call("create_table_from_query", { name: "sales", sql: FOUR_DATES });
    await page.goto(`${server.url}/w/${wb}`);
    await copyFromTable(page, "sales", "A2:B5", "2026-12-01");
    await page.getByRole("tab", { name: /^Data/ }).click();
    await go(page, "A1");
    await pasteBy(page, way);
    // The numbers beside them tell that the paste has arrived.
    await expect.poll(async () => (await overDates(ws))[3]).toBe("6");
    expect(await overDates(ws)).toEqual(["4", "46357", "TRUE", "6"]);
    const got = await cells(ws, 0, 4, 1);
    for (const r of [0, 1, 2, 3]) {
      expect(got.content(r, 0), "no text").not.toMatch(/^'/);
      expect(got.display(r, 0), "shown as a date, and not as its number").toMatch(/26/);
    }
    ws.close();
  });
}

test("issue_226: dates copied from a Table are dates in a sheet of another workbook", async ({ page }) => {
  await recordClipboard(page);
  const from = await server.createWorkbook("Dates from here"), source = await server.connect(from);
  await source.call("create_table_from_query", { name: "sales", sql: FOUR_DATES });
  const to = await server.createWorkbook("Dates to there"), ws = await server.connect(to);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: OVER_DATES });
  await page.goto(`${server.url}/w/${from}`);
  await copyFromTable(page, "sales", "A2:B5", "2026-12-01");
  const text = await copied(page), html = await copiedHtml(page);
  await page.goto(`${server.url}/w/${to}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await page.locator(".grid-host").focus();
  await paste(page, text, html);
  await expect.poll(async () => (await overDates(ws))[3]).toBe("6");
  expect(await overDates(ws)).toEqual(["4", "46357", "TRUE", "6"]);
  source.close();
  ws.close();
});

test("issue_226: dates, times, empty cells and text copied together from a Table each stay what they are", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Mixed from a table"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [1, 2, 3].flatMap((n) => [
    `=TEXT(B${n},"yyyy-mm-dd")`, `=ISNUMBER(B${n})`, `=TEXT(C${n},"yyyy-mm-dd hh:mm:ss")`, `=ISNUMBER(C${n})`, `=ISTEXT(D${n})`,
  ].map((value, i) => ({ row: n - 1, column: 6 + i, value }))) });
  // The last column is text, one of its values written like a date.
  await ws.call("create_table_from_query", { name: "visits", sql: `SELECT who, day, moment, code FROM (VALUES
    (1, 'Oslo', DATE '2026-12-01', TIMESTAMP '2026-12-01 14:30:15', '2026-12-01'),
    (2, 'Bergen', NULL, NULL, '007'),
    (3, 'Rome', DATE '2027-02-28', TIMESTAMP '2027-02-28 00:00:00', 'x')) v(n, who, day, moment, code) ORDER BY n` });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "visits", "A2:D4", "Rome");
  await page.getByRole("tab", { name: /^Data/ }).click();
  await go(page, "A1");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => (await cells(ws, 0, 3, 1)).display(2, 0)).toBe("Rome");
  const got = await cells(ws, 0, 3, 11);
  const read = (r: number) => [6, 7, 8, 9, 10].map((c) => got.display(r, c));
  expect(read(0)).toEqual(["2026-12-01", "TRUE", "2026-12-01 14:30:15", "TRUE", "TRUE"]);
  expect(read(2)).toEqual(["2027-02-28", "TRUE", "2027-02-28 00:00:00", "TRUE", "TRUE"]);
  expect([got.content(1, 1), got.content(1, 2)], "empty cells stay empty").toEqual(["", ""]);
  expect([got.display(0, 3), got.display(1, 3), got.display(1, 10)], "text stays as it is").toEqual(["2026-12-01", "007", "TRUE"]);
  ws.close();
});

test("issue_226: times, moments with parts of a second, decimals and long numbers of a Table each stay what they are", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Times from a table"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: ['=TEXT(B1,"hh:mm:ss")', "=ISNUMBER(B1)", "=ISTEXT(C1)", "=ISNUMBER(C1)", "=D1*2", "=ISTEXT(E1)", "=ISNUMBER(D1)"].map((value, i) => ({ row: 0, column: 6 + i, value })) });
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT 'x' AS who, TIME '09:15:42' AS clock, TIMESTAMP '2026-12-01 14:30:15.25' AS moment, 1.50::DECIMAL(10,2) AS price, 12345678901234567890::HUGEINT AS code" });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "log", "A2:E2", "09:15:42");
  await page.getByRole("tab", { name: /^Data/ }).click();
  await go(page, "A1");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => (await cells(ws, 0, 1, 1)).display(0, 0)).toBe("x");
  const got = await cells(ws, 0, 1, 13);
  // Twice the price is 3 for the text 1.50 too: the last one tells that it is a number.
  expect([6, 7, 8, 9, 10, 11, 12].map((c) => got.display(0, c))).toEqual(["09:15:42", "TRUE", "TRUE", "FALSE", "3", "TRUE", "TRUE"]);
  expect(got.held(0, 2), "a sheet shows whole seconds only: the exact text").toEqual(textCell("2026-12-01 14:30:15.25"));
  expect(got.display(0, 4), "every digit").toBe("12345678901234567890");
  ws.close();
});

// The clipboard has numbers with date formats for the other workbook; a Table there takes the text.
test("dates and times of a Table are the same in a Table of another workbook", async ({ page }) => {
  await recordClipboard(page);
  const from = await server.createWorkbook("Moments from here"), source = await server.connect(from);
  await source.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2026-12-01' AS day, TIMESTAMP '2026-12-01 14:30:15.123456' AS moment, TIME '09:15:42' AS clock" });
  const to = await server.createWorkbook("Moments to there"), ws = await server.connect(to);
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2020-01-01' AS day, TIMESTAMP '2020-01-01 00:00:00' AS moment, TIME '00:00:00' AS clock" });
  await page.goto(`${server.url}/w/${from}`);
  await copyFromTable(page, "log", "A2:C2", "09:15:42");
  const text = await copied(page), html = await copiedHtml(page);
  await page.goto(`${server.url}/w/${to}`);
  await expect(page.getByRole("grid", { name: "Sheet log" })).toBeVisible();
  await go(page, "A2");
  await paste(page, text, html);
  await expect.poll(async () => (await ws.call("query", { sql: "SELECT day, moment, clock FROM log" })).rows).toEqual([["2026-12-01", "2026-12-01 14:30:15.123456", "09:15:42"]]);
  source.close();
  ws.close();
});

// Right today, and has to stay.
test("dates from a Table stay text in cells for text, and so does a day that a sheet has no number for", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Dates as text"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_style", { sheet: 0, area: { row: 0, column: 0, rows: 1, columns: 1 }, style: { num_fmt: "@" } });
  await ws.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 6, value: "=ISNUMBER(A1)" }] });
  await ws.call("create_table_from_query", { name: "days", sql: "SELECT * FROM (VALUES (DATE '2026-12-01'), (DATE '1850-01-01')) v(day) ORDER BY day DESC" });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "days", "A2:A3", "1850-01-01");
  await page.getByRole("tab", { name: /^Data/ }).click();
  await go(page, "A1");
  await pasteBy(page, "Values only");
  await expect.poll(async () => (await cells(ws, 0, 2, 1)).display(1, 0)).toBe("1850-01-01");
  const got = await cells(ws, 0, 2, 7);
  expect([got.display(0, 0), got.display(0, 6)]).toEqual(["2026-12-01", "FALSE"]);
  ws.close();
});

// Pasted partly over a Table and partly beside it, which goes another way than a paste into a sheet.
test("issue_226: dates copied from a Table are dates in the cells beside another Table too", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Dates over the edge"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "visits", sql: "SELECT DATE '2026-12-01' + i::INTEGER AS day, DATE '2027-01-04' + i::INTEGER AS due FROM range(2) r(i) ORDER BY i" });
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2020-01-01' AS day FROM range(2)" });
  const sheet = (await ws.call<{ index: number; name: string }[]>("sheets")).find((s) => s.name === "log")!.index;
  await ws.call("sheet_set", { sheet, inputs: ["=ISNUMBER(B2)", "=MAX(B2:B3)", `=COUNTIFS(B2:B3,">=2027-01-04")`].map((value, i) => ({ row: 0, column: 5 + i, value })) });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "visits", "A2:B3", "2027-01-05");
  await page.getByRole("tab", { name: /log$/ }).click();
  await expect(page.getByRole("grid", { name: "Sheet log" })).toBeVisible();
  await go(page, "A2");
  await pasteBy(page, "Mod+V");
  // The days in the Table tell that the paste has arrived: it is one step.
  await expect.poll(() => server.exportCsv(wb, { table: "log" })).toMatch(/2026-12-01\s+2026-12-02/);
  const got = await cells(ws, sheet, 1, 8);
  expect([5, 6, 7].map((c) => got.display(0, c))).toEqual(["TRUE", "46392", "2"]);
  ws.close();
});

// Right today, and has to stay.
test("dates from a Table stay the same days in another Table, and text in its text column stays as written", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Dates between tables"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "visits", sql: "SELECT DATE '2026-12-01' + i::INTEGER AS day, DATE '2027-01-04' + i::INTEGER AS due FROM range(2) r(i) ORDER BY i" });
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2020-01-01' AS day, 'x' AS note FROM range(2)" });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "visits", "A2:B3", "2027-01-05");
  await page.getByRole("tab", { name: /log$/ }).click();
  await expect(page.getByRole("grid", { name: "Sheet log" })).toBeVisible();
  await go(page, "A2");
  await pasteBy(page, "Mod+V");
  await expect.poll(() => server.exportCsv(wb, { table: "log" })).toMatch(/2026-12-01,2027-01-04\s+2026-12-02,2027-01-05/);
  // Text from another program that only looks like a date.
  await go(page, "B3");
  await paste(page, "1/12/26");
  await expect.poll(() => server.exportCsv(wb, { table: "log" })).toMatch(/2026-12-01,2027-01-04\s+2026-12-02,1\/12\/26/);
  ws.close();
});

// Right today, and has to stay.
for (const way of ["Mod+V", "Values only"] as const) {
  test(`dates copied from one sheet are dates in another one (${way})`, async ({ page }) => {
    await recordClipboard(page);
    const wb = await server.createWorkbook("Dates between sheets"), ws = await server.connect(wb);
    await ws.call("sheet_create", { name: "Data" });
    await ws.call("sheet_create", { name: "Other" });
    await ws.call("sheet_set", { sheet: 0, inputs: OVER_DATES });
    await ws.call("sheet_set", { sheet: 1, inputs: [0, 1, 2, 3].flatMap((i) => [{ row: i, column: 0, value: "2026-12-01" }, { row: i, column: 1, value: String(i) }]) });
    await page.goto(`${server.url}/w/${wb}`);
    await page.getByRole("tab", { name: /^Other/ }).click();
    await go(page, "A1:B4");
    await page.keyboard.press("ControlOrMeta+c");
    await expect.poll(() => copied(page)).not.toBe("");
    await page.getByRole("tab", { name: /^Data/ }).click();
    await go(page, "A1");
    await pasteBy(page, way);
    await expect.poll(async () => (await overDates(ws))[3]).toBe("6");
    expect(await overDates(ws)).toEqual(["4", "46357", "TRUE", "6"]);
    ws.close();
  });
}

// Values that a paste must not change without a word: parts of a second, days of early 1900, and
// dates where they do not fit.

const ONE_MOMENT = "SELECT TIMESTAMP '2026-12-01 14:30:15.999' AS moment, TIME '09:15:42.125' AS clock, 'x' AS who";

/** Copy these cells of a Table in the workbook `from`, and open the workbook `to` with the copy on the clipboard. */
async function carryFromTable(page: Page, from: string, to: string, table: string, range: string, holds: string) {
  await page.goto(`${server.url}/w/${from}`);
  await copyFromTable(page, table, range, holds);
  const text = await copied(page), html = await copiedHtml(page);
  expect(html, "the copy has HTML for another workbook").toContain("<table");
  await page.goto(`${server.url}/w/${to}`);
  await expect(page.locator(".cell-ref")).toHaveText(/\S/);
  await setClipboard(page, text, html);
}

/** Open the sheet of a Table. */
async function openTable(page: Page, table: string) {
  await page.getByRole("tab", { name: new RegExp(`${table}$`) }).click();
  await expect(page.getByRole("grid", { name: `Sheet ${table}` })).toBeVisible();
}

for (const [column, cell] of [["whole numbers", "A2"], ["numbers", "B2"], ["decimals", "C2"]] as const) {
  test(`issue_226: a date from a Table of another workbook is refused by a column of ${column}, and nothing is stored`, async ({ page }) => {
    await recordClipboard(page);
    const from = await server.createWorkbook("A date from here"), source = await server.connect(from);
    await source.call("create_table_from_query", { name: "sales", sql: "SELECT DATE '2026-12-01' AS day" });
    const to = await server.createWorkbook("Numbers there"), ws = await server.connect(to);
    await ws.call("create_table_from_query", { name: "stock", sql: "SELECT 1::INTEGER AS pieces, 2.5::DOUBLE AS weight, 3.50::DECIMAL(10,2) AS price" });
    const stored = async () => (await ws.call("query", { sql: "SELECT pieces, weight, price FROM stock" })).rows;
    const before = await stored();
    await carryFromTable(page, from, to, "sales", "A2", "2026-12-01");
    await openTable(page, "stock");
    await go(page, cell);
    await pasteBy(page, "Mod+V");
    // Either answer ends the wait: the refusal at the cell, or the word that it was pasted.
    await expect(page.locator(".grid-note").or(page.locator(".toast").filter({ hasText: /^Pasted/ })).first()).toBeVisible();
    expect(await stored(), "the numbers are as they were").toEqual(before);
    await expect(page.locator(".grid-note")).toContainText("Nothing was pasted");
    await expect(page.locator(".grid-note")).toContainText("2026-12-01");
    source.close();
    ws.close();
  });
}

test("issue_226: a moment and a time of a Table with parts of a second are their exact text in a sheet", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Parts of a second"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("create_table_from_query", { name: "log", sql: ONE_MOMENT });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "log", "A2:C2", "14:30:15.999");
  await page.getByRole("tab", { name: /^Data/ }).click();
  await go(page, "A1");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => (await cells(ws, 0, 1, 3)).display(0, 2)).toBe("x");
  const got = await cells(ws, 0, 1, 3);
  expect([got.held(0, 0), got.held(0, 1)]).toEqual([textCell("2026-12-01 14:30:15.999"), textCell("09:15:42.125")]);
  ws.close();
});

test("issue_226: with Values only, a moment of a Table is its exact text, in a cell for text and in another one", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Exact text"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  // The first row is for text, the second one has no format.
  await ws.call("sheet_style", { sheet: 0, area: { row: 0, column: 0, rows: 1, columns: 2 }, style: { num_fmt: "@" } });
  await ws.call("create_table_from_query", { name: "log", sql: ONE_MOMENT });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "log", "A2:C2", "14:30:15.999");
  await page.getByRole("tab", { name: /^Data/ }).click();
  for (const row of [0, 1]) {
    await go(page, `A${row + 1}`);
    await pasteBy(page, "Values only");
    await expect.poll(async () => (await cells(ws, 0, 2, 3)).display(row, 2)).toBe("x");
  }
  const got = await cells(ws, 0, 2, 3);
  for (const row of [0, 1]) expect([got.held(row, 0), got.held(row, 1)]).toEqual([textCell("2026-12-01 14:30:15.999"), textCell("09:15:42.125")]);
  ws.close();
});

test("issue_226: a number shown as hours and minutes in another workbook is the same number beside a Table", async ({ page }) => {
  await recordClipboard(page);
  const from = await server.createWorkbook("Hours from here"), source = await server.connect(from);
  await source.call("sheet_create", { name: "Data" });
  await source.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "7" }, { row: 0, column: 1, value: "0.123456789" }] });
  await source.call("sheet_style", { sheet: 0, area: { row: 0, column: 1, rows: 1, columns: 1 }, style: { num_fmt: "[h]:mm" } });
  const to = await server.createWorkbook("Hours to there"), ws = await server.connect(to);
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT 1::INTEGER AS n" });
  const sheet = (await ws.call<{ index: number; name: string }[]>("sheets")).find((s) => s.name === "log")!.index;
  await ws.call("sheet_set", { sheet, inputs: ["=ISNUMBER(B2)", '=TEXT(B2*1000000000,"0")'].map((value, i) => ({ row: 0, column: 5 + i, value })) });
  await page.goto(`${server.url}/w/${from}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await go(page, "A1:B1");
  await page.keyboard.press("ControlOrMeta+c");
  await expect.poll(() => copied(page)).toMatch(/^7\t2:5\d$/);
  const text = await copied(page), html = await copiedHtml(page);
  await page.goto(`${server.url}/w/${to}`);
  await expect(page.getByRole("grid", { name: "Sheet log" })).toBeVisible();
  await go(page, "A2");
  await paste(page, text, html);
  // The number in the Table tells that the paste has arrived: it is one step.
  await expect.poll(async () => (await ws.call("query", { sql: "SELECT n FROM log" })).rows).toEqual([[7]]);
  const got = await cells(ws, sheet, 1, 7);
  expect([got.display(0, 5), got.display(0, 6)]).toEqual(["TRUE", "123456789"]);
  source.close();
  ws.close();
});

test("issue_226: a moment of a Table keeps its parts of a second in the cells beside another Table", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Moments over the edge"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "visits", sql: "SELECT DATE '2026-12-01' AS day, TIMESTAMP '2026-12-01 14:30:15.999' AS moment" });
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2020-01-01' AS day" });
  const sheet = (await ws.call<{ index: number; name: string }[]>("sheets")).find((s) => s.name === "log")!.index;
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "visits", "A2:B2", "14:30:15.999");
  await openTable(page, "log");
  await go(page, "A2");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => (await ws.call("query", { sql: "SELECT day FROM log" })).rows).toEqual([["2026-12-01"]]);
  expect((await cells(ws, sheet, 2, 2)).held(1, 1)).toEqual(textCell("2026-12-01 14:30:15.999"));
  ws.close();
});

test("issue_226: with Values only, a date from a Table of another workbook is a date, and its text in a cell for text", async ({ page }) => {
  await recordClipboard(page);
  const from = await server.createWorkbook("Values from here"), source = await server.connect(from);
  await source.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2026-12-01' AS day, TIMESTAMP '2026-12-01 14:30:15.999' AS moment, 'x' AS who" });
  const to = await server.createWorkbook("Values to there"), ws = await server.connect(to);
  await ws.call("sheet_create", { name: "Data" });
  // The first row has no format, the second one is for text.
  await ws.call("sheet_style", { sheet: 0, area: { row: 1, column: 0, rows: 1, columns: 2 }, style: { num_fmt: "@" } });
  await ws.call("sheet_set", { sheet: 0, inputs: ["=ISNUMBER(A1)", '=TEXT(A1,"yyyy-mm-dd")', "=ISNUMBER(A2)"].map((value, i) => ({ row: 0, column: 6 + i, value })) });
  await carryFromTable(page, from, to, "log", "A2:C2", "14:30:15.999");
  for (const row of [0, 1]) {
    await go(page, `A${row + 1}`);
    await pasteBy(page, "Values only");
    await expect.poll(async () => (await cells(ws, 0, 2, 3)).display(row, 2)).toBe("x");
  }
  const got = await cells(ws, 0, 2, 9);
  expect({ shown: got.display(0, 0), isDate: [got.display(0, 6), got.display(0, 7)], text: [got.display(1, 0), got.display(1, 1)], textIsNumber: got.display(0, 8) })
    .toEqual({ shown: "2026-12-01", isDate: ["TRUE", "2026-12-01"], text: ["2026-12-01", "2026-12-01 14:30:15.999"], textIsNumber: "FALSE" });
  expect(got.held(0, 1)).toEqual(textCell("2026-12-01 14:30:15.999"));
  source.close();
  ws.close();
});

const EARLY_DAYS = `SELECT day, day + TIME '08:00:00' AS moment, TIME '09:15:42' AS clock
  FROM (VALUES (DATE '1900-01-01'), (DATE '1900-02-28'), (DATE '1900-03-01')) v(day) ORDER BY day`;

// Other spreadsheet programs count a 29 February 1900, so their numbers for the days before it are others.
test("issue_226: days before March 1900 are copied for other spreadsheet programs as text, and later days as numbers", async ({ page }) => {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Early days"), ws = await server.connect(wb);
  await ws.call("create_table_from_query", { name: "early", sql: EARLY_DAYS });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "early", "A2:C4", "1900-03-01");
  const html = await copiedHtml(page);
  const given = await page.evaluate((html) => [...new DOMParser().parseFromString(html, "text/html").querySelectorAll("tr")].map((tr) => [...tr.querySelectorAll("td")].map((td) => {
    const value = JSON.parse(td.getAttribute("data-sheets-value") ?? "{}");
    return `${td.textContent} ${td.hasAttribute("x:num") || value["1"] === 3 ? "number" : "text"}`;
  })), html);
  expect(given).toEqual([
    ["1900-01-01 text", "1900-01-01 08:00:00 text", "09:15:42 number"],
    ["1900-02-28 text", "1900-02-28 08:00:00 text", "09:15:42 number"],
    ["1900-03-01 number", "1900-03-01 08:00:00 number", "09:15:42 number"],
  ]);
  ws.close();
});

// Right today, and has to stay.
test("days of early 1900 from a Table are the same days in another workbook, in a sheet and in a Table", async ({ page }) => {
  await recordClipboard(page);
  const days = ["1900-01-01", "1900-02-28", "1900-03-01"];
  const from = await server.createWorkbook("Early days from here"), source = await server.connect(from);
  await source.call("create_table_from_query", { name: "early", sql: EARLY_DAYS });
  const to = await server.createWorkbook("Early days to there"), ws = await server.connect(to);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("sheet_set", { sheet: 0, inputs: [1, 2, 3].flatMap((n) => [`=ISNUMBER(A${n})`, `=TEXT(A${n},"0")`].map((value, i) => ({ row: n - 1, column: 6 + i, value }))) });
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2020-01-01' AS day FROM range(3)" });
  await carryFromTable(page, from, to, "early", "A2:A4", "1900-03-01");
  await page.getByRole("tab", { name: /^Data/ }).click();
  await go(page, "A1");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => { const got = await cells(ws, 0, 3, 1); return [0, 1, 2].map((r) => got.display(r, 0)); }).toEqual(days);
  const got = await cells(ws, 0, 3, 8);
  expect([0, 1, 2].map((r) => [got.display(r, 6), got.display(r, 7)]), "dates, and not text").toEqual([["TRUE", "2"], ["TRUE", "60"], ["TRUE", "61"]]);
  await openTable(page, "log");
  await go(page, "A2");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => (await ws.call("query", { sql: "SELECT day FROM log ORDER BY day" })).rows).toEqual(days.map((day) => [day]));
  source.close();
  ws.close();
});

// Before and after #226: such a date is a number with a format, and not a date of the database.
test("a date of an ordinary cell of another workbook is still stored as its number in a number column", async ({ page }) => {
  await recordClipboard(page);
  const from = await server.createWorkbook("A sheet date from here"), source = await server.connect(from);
  await source.call("sheet_create", { name: "Data" });
  await source.call("sheet_set", { sheet: 0, inputs: [{ row: 0, column: 0, value: "2026-12-01" }] });
  await source.call("sheet_style", { sheet: 0, area: { row: 0, column: 0, rows: 1, columns: 1 }, style: { num_fmt: "yyyy-mm-dd" } });
  const to = await server.createWorkbook("Whole numbers there"), ws = await server.connect(to);
  await ws.call("create_table_from_query", { name: "stock", sql: "SELECT 1::INTEGER AS pieces" });
  await page.goto(`${server.url}/w/${from}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await go(page, "A1");
  await page.keyboard.press("ControlOrMeta+c");
  await expect.poll(() => copied(page)).toBe("2026-12-01");
  const text = await copied(page), html = await copiedHtml(page);
  await page.goto(`${server.url}/w/${to}`);
  await openTable(page, "stock");
  await go(page, "A2");
  await paste(page, text, html);
  await expect.poll(async () => (await ws.call("query", { sql: "SELECT pieces FROM stock" })).rows).toEqual([[46357]]);
  source.close();
  ws.close();
});

test("issue_226: a decimal from a Table of another workbook keeps its last zero as text", async ({ page }) => {
  await recordClipboard(page);
  const from = await server.createWorkbook("Prices from here"), source = await server.connect(from);
  await source.call("create_table_from_query", { name: "prices", sql: "SELECT 1.10::DECIMAL(10,2) AS price, 'x' AS who" });
  const to = await server.createWorkbook("Prices to there"), ws = await server.connect(to);
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT 'a' AS note, 'b' AS who" });
  await carryFromTable(page, from, to, "prices", "A2:B2", "1.10");
  await openTable(page, "log");
  await go(page, "A2");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => (await ws.call("query", { sql: "SELECT who FROM log" })).rows).toEqual([["x"]]);
  expect((await ws.call("query", { sql: "SELECT note FROM log" })).rows).toEqual([["1.10"]]);
  source.close();
  ws.close();
});

/** What a sheet is sent for a value of a Table's column, in every way of pasting. */
function intoSheet(text: string, kind: Kind): PastedCell {
  const c = valueOut(text, kind);
  return c.from ? tableCell(c) : { value: c.display, ...(c.kind === "text" ? { text: true } : {}) };
}

// The rules for a sheet, without a page.
test("issue_226: parts of a second, time zones and numbers that a sheet cannot hold are sent to it as text", () => {
  for (const [text, kind] of [
    ["2026-12-01 23:59:59.999999", "datetime"], ["2026-12-01 14:30:15.5", "datetime"], ["2026-12-01 14:30:15.25", "datetime"], ["2026-12-01 14:30:15.999+00", "datetime"],
    ["2026-12-01 14:30:15+00", "datetime"], ["2026-12-01 14:30:15+00:00", "datetime"], ["09:15:42+00", "time"],
    ["23:59:59.999", "time"], ["10000000000000000000", "int"], ["12345678901234567890", "int"],
  ] as const) expect.soft(intoSheet(text, kind), text).toEqual({ value: text, text: true });
});

// Right today, and has to stay (no page needed).
test("whole seconds, days and decimals of a Table are numbers for a sheet, and text columns stay text", () => {
  const seconds = (text: string, kind: "datetime" | "time") => { const n = valueOut(text, kind).number!; return ((n - Math.floor(n)) * 86_400).toFixed(3); };
  expect(seconds("2026-12-01 14:30:15", "datetime")).toBe("52215.000");
  expect(seconds("09:15:42", "time")).toBe("33342.000");
  expect(sheetTime("2026-12-01")?.number).toBe(46357);
  for (const [text, kind] of [["2026-12-01 14:30:15", "datetime"], ["09:15:42", "time"], ["2026-12-01", "date"], ["1.10", "number"]] as const) expect(intoSheet(text, kind).text, text).toBeUndefined();
  for (const text of ["2026-12-01", "09:15:42", "1.10", "007"]) expect(valueOut(text, "text")).toEqual({ display: text, kind: "text" });
  expect(valueOut("1.10", "number")).toMatchObject({ display: "1.10", kind: "number", number: 1.1 });
});

for (const way of ["Mod+V", "Values only"] as const) {
  test(`issue_226: the last moment of a day stays on its day in a sheet, and in a Table it is copied to from there (${way})`, async ({ page }) => {
    await recordClipboard(page);
    const last = "2026-12-01 23:59:59.999999", clock = "23:59:59.999";
    const wb = await server.createWorkbook("End of a day"), ws = await server.connect(wb);
    await ws.call("sheet_create", { name: "Data" });
    await ws.call("create_table_from_query", { name: "log", sql: `SELECT TIMESTAMP '${last}' AS moment, TIME '${clock}' AS clock, 'x' AS who` });
    await ws.call("create_table_from_query", { name: "kept", sql: `SELECT 'a' AS note, 'b' AS hour, TIMESTAMP '2020-01-01 00:00:00' AS moment` });
    const stored = async () => (await ws.call("query", { sql: "SELECT note, hour, moment FROM kept" })).rows[0] as string[];
    const start = (await stored())[2];
    await page.goto(`${server.url}/w/${wb}`);
    await copyFromTable(page, "log", "A2:C2", last);
    await page.getByRole("tab", { name: /^Data/ }).click();
    await go(page, "A1");
    await pasteBy(page, way);
    await expect.poll(async () => (await cells(ws, 0, 1, 3)).display(0, 2)).toBe("x");
    const got = await cells(ws, 0, 1, 3);
    // Soft: what is stored further on is told too.
    expect.soft([got.held(0, 0), got.held(0, 1)]).toEqual([textCell(last), textCell(clock)]);
    // From the sheet into the text columns of another Table, and the moment into its column of moments.
    const carry = async (range: string, to: string) => {
      await page.getByRole("tab", { name: /^Data/ }).click();
      await go(page, range);
      await setClipboard(page, "");
      await page.keyboard.press("ControlOrMeta+c");
      await expect.poll(() => copied(page)).not.toBe("");
      await openTable(page, "kept");
      await go(page, to);
      await pasteBy(page, "Mod+V");
    };
    await carry("A1:B1", "A2");
    await expect.poll(async () => (await stored())[0]).not.toBe("a");
    expect.soft((await stored()).slice(0, 2)).toEqual([last, clock]);
    await carry("A1", "C2");
    // It is stored as it is, or refused.
    await expect.poll(async () => (await stored())[2] !== start || await page.locator(".grid-note").count() > 0).toBe(true);
    expect([last, start]).toContain((await stored())[2]);
    ws.close();
  });
}

test("issue_226: half a second of a Table never becomes the next second, wherever it is pasted", async ({ page }) => {
  await recordClipboard(page);
  const half = "2026-12-01 14:30:15.5", query = `SELECT DATE '2026-12-01' AS day, TIMESTAMP '${half}' AS moment, 'x' AS who`;
  const wb = await server.createWorkbook("Half a second"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("create_table_from_query", { name: "visits", sql: query });
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2020-01-01' AS day" });
  const log = (await ws.call<{ index: number; name: string }[]>("sheets")).find((s) => s.name === "log")!.index;
  const other = await server.createWorkbook("Half a second there"), there = await server.connect(other);
  await there.call("sheet_create", { name: "Data" });
  await page.goto(`${server.url}/w/${wb}`);
  await copyFromTable(page, "visits", "A2:C2", half);
  const text = await copied(page), html = await copiedHtml(page);
  const ways = ["Mod+V", "Values only"] as const;
  for (const [row, way] of ways.entries()) {
    await page.getByRole("tab", { name: /^Data/ }).click();
    await go(page, `A${row + 1}`);
    await pasteBy(page, way);
    await expect.poll(async () => (await cells(ws, 0, 2, 3)).display(row, 2)).toBe("x");
    expect.soft((await cells(ws, 0, 2, 3)).held(row, 1), way).toEqual(textCell(half));
  }
  // The day goes into the Table and the moment beside it.
  await openTable(page, "log");
  await go(page, "A2");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => (await cells(ws, log, 2, 3)).display(1, 2)).toBe("x");
  expect.soft((await cells(ws, log, 2, 3)).held(1, 1), "beside a Table").toEqual(textCell(half));
  await page.goto(`${server.url}/w/${other}`);
  await expect(page.locator(".cell-ref")).toHaveText("A1");
  await setClipboard(page, text, html);
  for (const [row, way] of ways.entries()) {
    await go(page, `A${row + 1}`);
    await pasteBy(page, way);
    await expect.poll(async () => (await cells(there, 0, 2, 3)).display(row, 2)).toBe("x");
    expect.soft((await cells(there, 0, 2, 3)).held(row, 1), `another workbook, ${way}`).toEqual(textCell(half));
  }
  there.close();
  ws.close();
});

/** A workbook with a moment that has a time zone in a Table, pasted into a sheet in both ways and beside a
 *  Table. `shown`: a time zone for the column, and the time of day it shows then. */
async function pasteZoned(page: Page, moment: string, shown?: { timezone: string; clock: string }) {
  await recordClipboard(page);
  const wb = await server.createWorkbook("Moments with a zone"), ws = await server.connect(wb);
  await ws.call("sheet_create", { name: "Data" });
  await ws.call("create_table_from_query", { name: "visits", sql: `SELECT DATE '2026-12-01' AS day, TIMESTAMPTZ '${moment}' AS moment, 'x' AS who` });
  await ws.call("create_table_from_query", { name: "log", sql: "SELECT DATE '2020-01-01' AS day" });
  const log = (await ws.call<{ index: number; name: string }[]>("sheets")).find((s) => s.name === "log")!.index;
  if (shown) await ws.call("save_presentation", { table: "visits", presentation: { ...await ws.call("presentation", { table: "visits" }), formats: { moment: { kind: "datetime", decimals: 0, locale: "en-US", timezone: shown.timezone } } } });
  await page.goto(`${server.url}/w/${wb}`);
  if (shown) {
    await openTable(page, "visits");
    await go(page, "B2");
    await expect(page.getByRole("gridcell")).toContainText(shown.clock);
  }
  await copyFromTable(page, "visits", "A2:C2", moment);
  for (const [row, way] of (["Mod+V", "Values only"] as const).entries()) {
    await page.getByRole("tab", { name: /^Data/ }).click();
    await go(page, `A${row + 1}`);
    await pasteBy(page, way);
    await expect.poll(async () => (await cells(ws, 0, 2, 3)).display(row, 2)).toBe("x");
  }
  await openTable(page, "log");
  await go(page, "A2");
  await pasteBy(page, "Mod+V");
  await expect.poll(async () => (await cells(ws, log, 2, 3)).display(1, 2)).toBe("x");
  const data = await cells(ws, 0, 2, 3), beside = await cells(ws, log, 2, 3);
  ws.close();
  return { modV: data.held(0, 1), valuesOnly: data.held(1, 1), besideTable: beside.held(1, 1) };
}

test("issue_226: a moment with a time zone and parts of a second is its exact text in a sheet and beside a Table", async ({ page }) => {
  const exact = textCell("2026-12-01 14:30:15.999+00");
  expect(await pasteZoned(page, "2026-12-01 14:30:15.999+00")).toEqual({ modV: exact, valuesOnly: exact, besideTable: exact });
});

// A sheet has no time zone, and the column can show the moment in another one: a time without its zone would mislead.
test("issue_226: a moment with a time zone and whole seconds is its exact text in a sheet and beside a Table", async ({ page }) => {
  const exact = textCell("2026-12-01 14:30:15+00");
  expect(await pasteZoned(page, "2026-12-01 14:30:15+00")).toEqual({ modV: exact, valuesOnly: exact, besideTable: exact });
});

test("issue_226: a moment that its column shows in another time zone is its exact text, with its zone, in a sheet", async ({ page }) => {
  const exact = textCell("2026-12-01 14:30:15+00");
  expect(await pasteZoned(page, "2026-12-01 14:30:15+00", { timezone: "Asia/Kolkata", clock: "20:00:15" })).toEqual({ modV: exact, valuesOnly: exact, besideTable: exact });
});

for (const way of ["Mod+V", "Values only"] as const) {
  test(`issue_226: a whole number of 20 digits that ends in zeros stays text in a sheet (${way})`, async ({ page }) => {
    await recordClipboard(page);
    const wb = await server.createWorkbook("Long numbers"), ws = await server.connect(wb);
    await ws.call("sheet_create", { name: "Data" });
    await ws.call("create_table_from_query", { name: "codes", sql: "SELECT 10000000000000000000::HUGEINT AS code, 'x' AS who" });
    await page.goto(`${server.url}/w/${wb}`);
    await copyFromTable(page, "codes", "A2:B2", "10000000000000000000");
    await page.getByRole("tab", { name: /^Data/ }).click();
    await go(page, "A1");
    await pasteBy(page, way);
    await expect.poll(async () => (await cells(ws, 0, 1, 2)).display(0, 1)).toBe("x");
    expect((await cells(ws, 0, 1, 2)).held(0, 0)).toEqual(textCell("10000000000000000000"));
    ws.close();
  });
}

// One row is copied, and its HTML is made as long as that of 33,333 such rows, 99,999 cells, by a comment
// after the table: what counts is the length that is read, and so many rows would take long.
test("issue_226: codes keep their zeros in another workbook when a full copy has moments and long notes", async ({ page }) => {
  await recordClipboard(page);
  const from = await server.createWorkbook("A full copy from here"), source = await server.connect(from);
  await source.call("create_table_from_query", { name: "log", sql: "SELECT TIMESTAMP '2026-12-01 14:30:15' AS moment, '007' AS code, repeat('n', 250) AS note" });
  const to = await server.createWorkbook("A full copy to there"), ws = await server.connect(to);
  await ws.call("sheet_create", { name: "Data" });
  await carryFromTable(page, from, to, "log", "A2:C2", "007");
  await go(page, "A1");
  await page.evaluate(() => {
    const w = window as unknown as { __copied: string; __copiedHtml: string };
    const html = w.__copiedHtml, row = html.slice(html.indexOf("<tr"), html.lastIndexOf("</tr>") + 5);
    const data = new DataTransfer();
    data.setData("text/plain", w.__copied);
    data.setData("text/html", `${html}<!--${" ".repeat(row.length * 33_332)}-->`);
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", { value: data });
    document.querySelector(".grid-host")!.dispatchEvent(event);
  });
  await expect.poll(async () => (await cells(ws, 0, 1, 3)).display(0, 2)).toMatch(/^n{250}$/);
  const got = await cells(ws, 0, 1, 3);
  expect(got.held(0, 1)).toEqual(textCell("007"));
  expect(got.display(0, 0)).toBe("2026-12-01 14:30:15");
  source.close();
  ws.close();
});
