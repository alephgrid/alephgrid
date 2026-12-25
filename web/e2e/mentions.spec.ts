// A comment that names somebody reaches them, on a server with accounts and no other setting.
import { expect, test } from "@playwright/test";
import { Server } from "./server";

test("a mention reaches the person it names without the review group", async ({ browser }) => {
  const server = new Server(["--auth", "accounts", "--features", "teams"]);
  // The test server shows every group unless it is told which; accounts bring `teams` anyway.
  await server.start();
  try {
    const ada = await browser.newContext(), vera = await browser.newContext(), url = server.url;
    const headers = { Origin: url, "X-Alephgrid-CSRF": "1" };
    const post = async (ctx: typeof ada, path: string, data: unknown) => {
      const r = await ctx.request.post(`${url}${path}`, { data, headers });
      expect(r.ok(), `${path}: ${r.status()} ${await r.text()}`).toBe(true);
      return r.json();
    };
    await post(ada, "/api/auth/setup", { code: /setup code (\S+)/.exec(server.output)![1], email: "ada@example.com", name: "Ada", password: "correct horse battery" });
    const [space] = await (await ada.request.get(`${url}/api/spaces`)).json();
    const wb = (await post(ada, "/api/workbooks", { name: "Plan", space: space.id })).id;
    const invite = await post(ada, `/api/orgs/${space.org_id}/invites`, { email: "vera@example.com", space: space.id, space_role: "commenter" });
    await post(vera, "/api/invites/accept", { code: invite.code, name: "Vera", password: "a long enough password" });

    const page = await ada.newPage();
    await page.goto(url);
    await page.evaluate(async (wb) => new Promise<void>((ok, fail) => {
      const ws = new WebSocket(`ws://${location.host}/ws/${wb}`);
      const send = (id: number, op: string, params: object) => ws.send(JSON.stringify({ id, op, ...params }));
      ws.onmessage = (m) => {
        const msg = JSON.parse(String(m.data));
        if (msg.event === "hello") return send(1, "sheet_create", { name: "Data" });
        if (msg.ok === false) return fail(new Error(msg.error));
        if (msg.id === 1) send(2, "comment_people", {});
        else if (msg.id === 2) send(3, "add_comment", { sheet: 0, row: 3, column: 1, text: "@Vera look", mentions: [msg.result.find((p: { name: string }) => p.name === "Vera").id] });
        else if (msg.id === 3) { ws.close(); ok(); }
      };
      ws.onerror = () => fail(new Error("websocket failed"));
    }), wb);

    await expect.poll(async () => (await (await vera.request.get(`${url}/api/mentions`)).json()).length).toBe(1);
    const hers = await vera.newPage();
    await hers.goto(url);
    const way = hers.getByRole("navigation", { name: "Mentions" }).getByRole("link", { name: /Mentions/ });
    await expect(way).toContainText("1");
    // Nothing else of Review is shown.
    await expect(hers.getByRole("link", { name: /^Review/ })).toHaveCount(0);
    await way.click();
    await expect(hers).toHaveURL(/\/review\?show=mentions$/);
    await expect(hers.getByRole("heading", { name: "Mentions", level: 1 })).toBeVisible();
    await expect(hers.getByText("Decided")).toHaveCount(0);
    const row = hers.getByRole("button", { name: /mentioned you/ });
    await expect(row).toContainText("Plan · B4");
    if (process.env.SHOTS) await hers.screenshot({ path: `${process.env.SHOTS}/mentions.png` });
    await row.click();
    await expect(hers).toHaveURL(new RegExp(`/w/${wb}`));
    await expect(hers.getByText("@Vera look")).toBeVisible();
    await expect(hers.getByText("Can comment", { exact: true })).toBeVisible();
    if (process.env.SHOTS) await hers.screenshot({ path: `${process.env.SHOTS}/commenter.png` });
    // The inbox itself still belongs to the review group.
    await hers.goto(`${url}/review`);
    await expect(hers).toHaveURL(`${url}/`);
  } finally { await server.dispose(); }
});
