// The OAuth consent page (EA.6.5) as the shipped server serves it: an agent client sends the
// person to /oauth/authorize, the server sends the browser on to /oauth/consent, the person
// answers, and the browser goes back to the client.
//
// The server reads a client's metadata only over https from a public address, so a test cannot
// be a client by itself. Three answers are therefore written here: the authorize redirect, what
// the request asks for, and where the browser goes after the answer. The page itself, its
// headers and the spaces it lists come from the server.

import { createServer, type Server as HttpServer } from "node:http";
import type { AddressInfo } from "node:net";
import { expect, test, type Page } from "@playwright/test";
import { Server } from "./server";

const server = new Server();
let app: HttpServer;
let back = "";
test.beforeAll(async () => {
  await server.start();
  // The agent client's own page, where the browser ends.
  app = createServer((_, res) => { res.setHeader("Content-Type", "text/html"); res.end("<h1>Back in the app</h1>"); });
  await new Promise<void>((ok) => app.listen(0, "127.0.0.1", ok));
  back = `http://127.0.0.1:${(app.address() as AddressInfo).port}/callback`;
});
test.afterAll(async () => {
  await server.dispose();
  await new Promise((ok) => app.close(ok));
});

/** Start as the client does; returns the answers the page posts. */
async function authorize(page: Page): Promise<Record<string, unknown>[]> {
  const answers: Record<string, unknown>[] = [];
  // The server answers authorize with a redirect. A test cannot fulfill a route with a redirect
  // in every browser (WebKit refuses), so the stand-in is a page that goes there at once.
  await page.route("**/oauth/authorize?*", (r) => r.fulfill({ contentType: "text/html",
    body: `<script>location.replace("/oauth/consent?request=req1")</script>` }));
  await page.route("**/api/oauth/requests/req1", (r) => r.fulfill({ json: {
    client: "Desk agent", client_id: "https://agent.example/client.json", redirect_host: "an app on your computer", scopes: ["read", "propose"], verified: false } }));
  await page.route("**/api/oauth/consent", (r) => {
    const body = r.request().postDataJSON();
    answers.push(body);
    return r.fulfill({ json: { redirect: `${back}?${body.approve ? "code=c1" : "error=access_denied"}&state=s1` } });
  });
  await page.goto(`${server.url}/oauth/authorize?response_type=code&client_id=x`);
  return answers;
}

test("the consent page opens after authorize, and Allow goes back to the app", async ({ page }) => {
  const answers = await authorize(page);
  await expect(page).toHaveURL(`${server.url}/oauth/consent?request=req1`);
  await expect(page.getByRole("heading", { name: "Connect “Desk agent”?" })).toBeVisible();
  const consent = page.locator(".consent-page");
  await expect(consent).toContainText("Unverified client: https://agent.example/client.json");
  await expect(consent).toContainText("an app on your computer");
  await expect(consent).toContainText("It can read the workbooks");
  await expect(page.getByRole("checkbox", { name: "It can propose changes for a person to review." })).toBeChecked();
  await expect(consent).toContainText("It can never approve or apply changes.");
  await page.getByRole("button", { name: "Allow" }).click();
  await expect(page).toHaveURL(`${back}?code=c1&state=s1`);
  await expect(page.getByRole("heading", { name: "Back in the app" })).toBeVisible();
  const spaces = await server.api<{ id: string }[]>("/api/spaces");
  expect(answers).toEqual([{ request: "req1", approve: true, space: spaces[0].id, scopes: ["read", "propose"] }]);
});

test("Deny goes back to the app without access", async ({ page }) => {
  const answers = await authorize(page);
  await page.getByRole("button", { name: "Deny" }).click();
  await expect(page).toHaveURL(`${back}?error=access_denied&state=s1`);
  expect(answers).toMatchObject([{ request: "req1", approve: false }]);
});

test("a request that has expired says so on the page", async ({ page }) => {
  // Nothing is written here: the page and the refusal both come from the server.
  const res = await page.goto(`${server.url}/oauth/consent?request=gone`);
  expect(res?.status()).toBe(200);
  await expect(page.getByRole("heading", { name: "Connect an agent" })).toBeVisible();
  await expect(page.getByText("this request has expired; start again from the app")).toBeVisible();
});

test("a signed-out person signs in first and comes back to the consent page", async ({ page }) => {
  const team = new Server(["--auth", "accounts"]);
  try {
    await team.start();
    const who = { email: "admin@example.com", password: "correct horse battery" };
    const code = /setup code (\S+)/.exec(team.output)?.[1];
    await team.api("/api/auth/setup", {
      method: "POST", headers: { "Content-Type": "application/json", Origin: team.url }, body: JSON.stringify({ code, name: "Ada", ...who }),
    });
    await page.goto(`${team.url}/oauth/consent?request=gone`);
    await expect(page).toHaveURL(`${team.url}/login?next=${encodeURIComponent("/oauth/consent?request=gone")}`);
    await page.getByLabel("Email").fill(who.email);
    await page.getByLabel("Password").fill(who.password);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    // The answer for a signed-in person comes from the server: this request does not exist.
    await expect(page).toHaveURL(`${team.url}/oauth/consent?request=gone`);
    await expect(page.getByText("this request has expired; start again from the app")).toBeVisible();
  } finally {
    await team.dispose();
  }
});
