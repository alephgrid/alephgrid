// The path this app is served under: "" for the default realm, "/realms/<slug>" for another
// realm (backlog EA.8). The server's dispatcher strips that prefix before the realm sees a
// request, so the app's code keeps using root paths ("/api/...", "/w/<id>"): installBase()
// puts the prefix on what leaves the page (fetches, WebSockets, history, links) and appPath()
// takes it off what the page reads from the address bar.

export const BASE: string = location.pathname.match(/^\/realms\/[a-z0-9][a-z0-9-]{0,30}[a-z0-9](?=\/|$)/)?.[0] ?? "";

/** A root path with this app's prefix. Absolute URLs and already-prefixed paths pass. */
export function withBase(path: string): string {
  if (!BASE || !path.startsWith("/") || path.startsWith("//")) return path;
  if (path === BASE || path.startsWith(BASE + "/") || path.startsWith(BASE + "?")) return path;
  return BASE + path;
}

/** The address bar's path without this app's prefix. */
export function appPath(): string {
  const p = location.pathname;
  if (!BASE || !p.startsWith(BASE)) return p;
  return p.slice(BASE.length) || "/";
}

let installed = false;

/** Prefix every request, socket, history entry and link of this page (realms only). */
export function installBase(): void {
  if (!BASE || installed) return;
  installed = true;
  const fetch0 = window.fetch.bind(window);
  window.fetch = (input: RequestInfo | URL, init?: RequestInit) => fetch0(typeof input === "string" ? withBase(input) : input, init);
  const WS = window.WebSocket;
  const toWs = (url: string | URL): string | URL => {
    if (typeof url !== "string") return url;
    try {
      const u = new URL(url, location.href);
      if (u.host === location.host) u.pathname = withBase(u.pathname);
      return u.toString();
    } catch { return url; }
  };
  window.WebSocket = class extends WS {
    constructor(url: string | URL, protocols?: string | string[]) { super(toWs(url), protocols); }
  } as typeof WebSocket;
  for (const name of ["pushState", "replaceState"] as const) {
    const orig = history[name].bind(history);
    history[name] = (data: unknown, unused: string, url?: string | URL | null) => orig(data, unused, typeof url === "string" ? withBase(url) : url);
  }
  const open0 = window.open.bind(window);
  window.open = (url?: string | URL, target?: string, features?: string) => open0(typeof url === "string" ? withBase(url) : url, target, features);
  // Links followed by the browser itself (new tab, SSO buttons).
  const fix = (e: Event) => {
    const a = (e.target as Element | null)?.closest?.("a[href]") as HTMLAnchorElement | null;
    const href = a?.getAttribute("href");
    if (a && href && href.startsWith("/") && !href.startsWith("//")) a.setAttribute("href", withBase(href));
  };
  document.addEventListener("click", fix, true);
  document.addEventListener("auxclick", fix, true);
  document.addEventListener("contextmenu", fix, true);
}
