import { appPath, installBase } from "./base";
installBase();
import "./tokens.css";
import "./styles.css";
import "./shell/shell.css";
import "./shell/getdata.css";
import "./shell/home.css";
import "./shell/agent.css";
import "./print/print.css";
import "./viewoptions.css";
import "./theme";
import { accountButton, invitePage, isOrgAdmin, isUnauthenticated, libraryDialog, loginPage, loginUrl, membersDialog, setupPage, tokensDialog, usageDialog } from "./account";
import { api, isRuntimeFailure, localSecret, redeemLaunch, seg, type Me, type SpaceListing } from "./api";
import { importFile } from "./shell/getdata";
import { bytes, counted, formatCompact, shortDay, shortStamp } from "./format";
import type { WorkbookListing } from "./types";
import { confirmDialog, el, formDialog, refusal, showMenu, toast, toastError, toastRoom, type MenuItem } from "./ui";
import { WorkbookScreen } from "./workbook";
import { isNotFound, showNotFound, waitForCompute } from "./compute";
import { brandMark, icon, type IconName } from "./icons";
import { themeButton } from "./theme";
import { agentsDialog } from "./agents";
import { lakeDialog } from "./lake";
import { approvalRequestPage, integrationsDialog } from "./integrations";
import { changesetApi, mentionApi } from "./changesets";
import { inboxPage, reviewPage } from "./review";
import { consentPage } from "./consent";
import { adminDialog } from "./admin";
import { spaceSettingsDialog } from "./share";
import { canAudit, readOnly } from "./roles";
import { byLink, openLink } from "./sharelinks";
import { templatesDialog } from "./templates";
import { assuranceDialog, evidenceDialog } from "./evidence";
import { startTour, tour } from "./tour";
import { selectBox, type Select } from "./shell/dropdown";
import { defineTour } from "./toursteps";
import { applyFeatures, features } from "./features";
import { localHome } from "./localhome";
import { dropUnused, keepWorkbook, sweepUnused, untitledName, unusedWorkbook } from "./newworkbook";
import { SAMPLE_ABOUT, SAMPLE_LABEL, SAMPLE_NAME, SAMPLE_ROWS } from "./sample";
import { store, stored } from "./storage";

const app = document.getElementById("app")!;
let current: WorkbookScreen | null = null;

/** U.02: leaving a workbook with changes the server has not acknowledged asks first; they
 *  are kept and resent while the workbook stays open, and would be lost by leaving. */
function mayLeave(): Promise<boolean> {
  const screen = current;
  return screen ? screen.goingAway(() => leaveNow(screen)) : Promise.resolve(true);
}

async function leaveNow(screen: WorkbookScreen): Promise<boolean> {
  if (!await screen.leave()) return false;
  // What is on its way over an open connection lands in a moment (a new workbook's first sheet,
  // which nobody typed, among it): only what stays behind is worth a question.
  for (let i = 0; i < 20 && screen.saving(); i++) await new Promise((r) => setTimeout(r, 50));
  // The answer may have been a refusal: then there is something to correct.
  if (!(await screen.leave(0) && await screen.givesUp())) return false;
  if (!screen.hasUnsaved()) return true;
  return confirmDialog("Leave with unsaved changes?",
    "Some changes have not reached the server yet. Stay and they are sent when the connection is back; leave and they are lost.", "Leave anyway");
}

function navigate(path: string): void {
  void mayLeave().then((ok) => {
    if (!ok) return;
    history.pushState(null, "", path);
    route();
  });
}

let shownPath = location.pathname + location.search;
window.addEventListener("popstate", () => {
  if (current?.hasUnsaved() || current?.typed()) {
    // Stay on the workbook (put its address back), then ask.
    const target = location.pathname + location.search;
    history.pushState(null, "", shownPath);
    void mayLeave().then((ok) => { if (ok) { history.pushState(null, "", target); route(); } });
    return;
  }
  route();
});
window.addEventListener("beforeunload", (e) => {
  // So does what is typed and not sent yet, or was refused: another page has no place for it.
  if (current?.hasUnsaved() || current?.typed()) { e.preventDefault(); e.returnValue = ""; }
});

let config: Awaited<ReturnType<typeof api.config>> | null = null;

let launched = false;
/** The server opened this page by itself (it started, or `alephgrid open`), and no page was
 *  shown since: the workbook opens, not the list. */
let starting = false;

/** Once per page: take a launch ticket from the address, and say so when this window only reads. */
async function launch(): Promise<void> {
  if (launched) return;
  launched = true;
  starting = await redeemLaunch() && !navigator.webdriver;
  await checkLocalSession();
}

/** Without accounts, say when this window only reads: it was not opened by the server, or the
 *  server restarted since, which ends the session. */
async function checkLocalSession(): Promise<void> {
  if (config?.auth !== "local") return;
  try {
    const reader = (await api.me()).kind === "local_reader";
    const shown = document.querySelector(".readonly-notice");
    if (!reader) shown?.remove();
    else if (!shown) {
      document.body.prepend(el("div", { class: "readonly-notice", role: "status" },
        ...(localSecret()
          ? ["Alephgrid was restarted. Your changes are kept in this window. To save them and go on editing, run ", el("code", {}, "alephgrid open"), " in a terminal on this computer."]
          : ["This window can only read. To make changes, run ", el("code", {}, "alephgrid open"), " in a terminal on this computer."])));
    }
  } catch { /* the page shows its own error */ }
}
window.addEventListener("alephgrid:reconnected", () => void checkLocalSession());

tour.attach({ navigate });

/** Show the page for the address, then let a running tour follow it. */
async function route(): Promise<void> {
  try {
    await show();
  } finally {
    tour.sync();
  }
}

async function show(): Promise<void> {
  shownPath = location.pathname + location.search;
  current?.dispose();
  current = null;
  const m = appPath().match(/^\/w\/([A-Za-z0-9_-]+)/);
  try {
    if (!config) {
      config = await api.config();
      applyFeatures(config);
      defineTour();
    }
    await launch();
    // `?tour` (a link, or the tour's e2e spec) starts the guided tour on this page.
    const params = new URLSearchParams(location.search);
    if (params.has("tour")) {
      params.delete("tour");
      const q = params.toString();
      history.replaceState(null, "", location.pathname + (q ? `?${q}` : ""));
      shownPath = location.pathname + location.search;
      startTour();
    }
    if (config.auth === "accounts") {
      // Pages that work without signing in.
      if (appPath() === "/setup") return setupPage(app, (p) => { config = null; navigate(p); });
      if (config.setup_required) return navigate("/setup");
      if (appPath() === "/share") return await openLink(app, navigate);
      if (appPath() === "/login") return loginPage(app, config, navigate);
      if (appPath() === "/invite") return await invitePage(app, config, navigate);
    }
    if (appPath() === "/oauth/consent") return await consentPage(app, new URLSearchParams(location.search).get("request") ?? "");
    // A page of a hidden feature, or of none, is the home screen, not an error.
    // Comments that name somebody reach them on every server with accounts; the rest of Review is the group's.
    const mentions = features().accounts && appPath() === "/review" && new URLSearchParams(location.search).get("show") === "mentions";
    if (!m && !mentions && appPath() !== "/" && !(features().review && /^\/(review|approve)(\/|$)/.test(appPath()))) {
      history.replaceState(null, "", "/");
      shownPath = location.pathname;
    }
    // Review (E4): the inbox and one page per changeset.
    if (appPath() === "/review") return await inboxPage(app, navigate);
    const rv = appPath().match(/^\/review\/([A-Za-z0-9_-]+)\/([A-Za-z0-9_-]+)$/);
    if (rv) return await reviewPage(app, rv[1], rv[2], navigate);
    // A push approval request for the signed-in person (it links to the review page).
    const ap = appPath().match(/^\/approve\/([A-Za-z0-9_-]+)$/);
    if (ap) return await approvalRequestPage(app, ap[1], navigate);
    if (m) await showWorkbook(m[1]);
    else await showHome();
  } catch (e) {
    if (isUnauthenticated(e)) {
      history.replaceState(null, "", loginUrl());
      return route();
    }
    if (isRuntimeFailure(e)) {
      // The server could not open the workbook (incompatible, held elsewhere, out of
      // capacity): say so, with the server's reason, and let the user retry.
      app.replaceChildren(el("div", { class: "fatal workbook-failure", role: "alert" },
        el("h2", {}, "This workbook can't be opened right now"), el("p", {}, e.message),
        el("div", { class: "empty-actions" },
          el("button", { class: "btn btn-primary", onclick: () => route() }, "Try again"),
          el("button", { class: "btn", onclick: () => navigate("/") }, "Back to workbooks"))));
      return;
    }
    if (m && isNotFound(e)) {
      showNotFound(app, () => navigate(homeUrl()));
      return;
    }
    // U.03b: a failed load can be retried in place; filters and search are kept (module state).
    app.replaceChildren(el("div", { class: "fatal", role: "alert" },
      el("h2", {}, m ? "This workbook couldn't be loaded" : "Workbooks couldn't be loaded"), el("p", {}, (e as Error).message),
      el("div", { class: "empty-actions" },
        el("button", { class: "btn btn-primary", onclick: () => route() }, "Try again"),
        m ? el("button", { class: "btn", onclick: () => navigate("/") }, "Back to workbooks") : null)));
  }
}

async function showWorkbook(id: string): Promise<void> {
  // Opening starts its compute; while that takes a moment the page says what it waits for.
  const here = location.pathname;
  // The holder of a link may ask for the workbook only.
  const ready = byLink(id) || await waitForCompute(id, app, () => navigate(homeUrl()), () => location.pathname === here);
  if (!ready || location.pathname !== here) return;
  const { workbook, role } = await api.get(id);
  // The person may have gone back while the workbook loaded: never draw it over another page.
  if (location.pathname !== here) return;
  document.title = `${workbook.name}${workbook.kept?.version_of ? " (saved version)" : ""} · Alephgrid`;
  const screen = new WorkbookScreen(workbook, () => navigate(homeUrl()), role);
  current = screen;
  app.replaceChildren(screen.root);
  await screen.start();
  // A review link (`/w/{id}?changeset={cs}`) opens the change over the workbook (E4.2).
  const cs = new URLSearchParams(location.search).get("changeset");
  if (cs && features().review) { navigate(`/review/${encodeURIComponent(id)}/${encodeURIComponent(cs)}`); return; }
}

// ------------------------------------------------------------------ home

/** "all" | "starred" | "recent" | "trash" | a space id */
type Scope = string;
type SortKey = "recent" | "name" | "created" | "size";

const home = {
  scope: "all" as Scope,
  query: "",
  sort: "recent" as SortKey,
  version: "",
  workbooks: [] as WorkbookListing[],
  spaces: [] as SpaceListing[],
  me: null as Me | null,
  trash: [] as WorkbookListing[],
};

function homeUrl(): string {
  return home.scope === "all" ? "/" : `/?in=${encodeURIComponent(home.scope)}`;
}

function relativeTime(secs?: number): string {
  if (!secs) return "–";
  const diff = Date.now() / 1000 - secs;
  if (diff < 60) return "just now";
  if (diff < 3600) return `${Math.floor(diff / 60)} min ago`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} h ago`;
  if (diff < 86400 * 7) return `${Math.floor(diff / 86400)} d ago`;
  return shortDay(secs * 1000);
}

const COMPUTE_LABEL: Record<string, string> = {
  sleeping: "Sleeping", queued: "Waiting for capacity", starting: "Starting", ready: "Ready", stopping: "Stopping",
};
const COMPUTE_TITLE: Record<string, string> = {
  sleeping: "Not running. Opening the workbook starts it; its data is kept on disk.",
  queued: "Waiting in line for server capacity; it opens by itself when there is room.",
  starting: "Opening its compute.",
  ready: "Running: open for editing.",
  stopping: "Finishing its work, then sleeping.",
};

/** Compute state of a workbook in the list (U.03): sleeping is neutral, not an error. */
function computeCell(w: WorkbookListing): HTMLElement {
  const c = w.compute ?? "sleeping";
  return el("span", { role: "cell", class: "muted hide-sm wb-compute", "data-compute": c, "data-id": w.id, title: COMPUTE_TITLE[c] },
    el("span", { class: "compute-dot", "aria-hidden": "true" }), COMPUTE_LABEL[c] ?? c);
}

let computeTimer = 0;
/** While the hub is shown, keep compute states current without re-rendering the page. */
function watchCompute(): void {
  clearInterval(computeTimer);
  computeTimer = window.setInterval(async () => {
    if (!document.querySelector(".home-layout")) { clearInterval(computeTimer); return; }
    if (document.hidden) return;
    try {
      const list = await api.list();
      for (const w of list) {
        const cell = document.querySelector<HTMLElement>(`.wb-compute[data-id="${w.id}"]`);
        if (cell && cell.dataset.compute !== (w.compute ?? "sleeping")) cell.replaceWith(computeCell(w));
      }
    } catch { /* the next tick tries again */ }
  }, 20_000);
}

function describeContents(w: WorkbookListing): string {
  const s = w.summary;
  if (!s || (!s.tables && !s.sheets)) return "Empty";
  const parts: string[] = [];
  if (s.tables) parts.push(counted(s.tables, "table"));
  if (s.sheets) parts.push(counted(s.sheets, "sheet"));
  if (s.rows) parts.push(`${formatCompact(s.rows)} rows`);
  return parts.join(" · ");
}

function inScope(w: WorkbookListing, scope: Scope): boolean {
  switch (scope) {
    case "all": return true;
    case "starred": return !!w.starred;
    case "recent": return Date.now() / 1000 - (w.opened_at ?? 0) < 86400 * 14;
    default: return w.space === scope;
  }
}

function scopeTitle(scope: Scope): string {
  switch (scope) {
    case "all": return "All workbooks";
    case "starred": return "Starred";
    case "recent": return "Recent";
    case "trash": return "Trash";
    default: return home.spaces.find((s) => s.id === scope)?.name ?? "Space";
  }
}

/** Spaces where the principal may create workbooks. */
function writableSpaces(): SpaceListing[] {
  return home.spaces.filter((s) => !readOnly(s.role));
}

/** Space that new workbooks land in, given the sidebar selection (the server picks otherwise). */
function targetSpace(): string | null {
  return writableSpaces().some((s) => s.id === home.scope) ? home.scope : null;
}

function visibleWorkbooks(): WorkbookListing[] {
  const q = home.query.trim().toLowerCase();
  const recency = (w: WorkbookListing) => Math.max(w.opened_at ?? 0, w.updated_at ?? 0, w.created_at);
  return home.workbooks
    .filter((w) => inScope(w, home.scope) && (!q || w.name.toLowerCase().includes(q)))
    .sort((a, b) => {
      switch (home.sort) {
        case "name": return a.name.localeCompare(b.name);
        case "created": return b.created_at - a.created_at;
        case "size": return b.size_bytes - a.size_bytes;
        default: return recency(b) - recency(a);
      }
    });
}

/** U.03b: the hub's shape while its lists load: the sidebar and placeholder rows. */
function homeSkeleton(): HTMLElement {
  const bars = (n: number, cls: string) => Array.from({ length: n }, () => el("span", { class: cls }));
  return el("div", { class: "home-layout home-loading" },
    el("aside", { class: "sidebar", "aria-hidden": "true" },
      el("div", { class: "brand big" }, brandMark(26), el("span", { class: "wordmark" }, "alephgrid")),
      el("div", { class: "nav" }, ...bars(3, "skeleton-bar skeleton-nav"))),
    el("main", { class: "home-main" },
      el("div", { class: "home-top" }, el("span", { class: "skeleton-bar skeleton-search" })),
      el("div", { class: "home-skeleton", role: "status", "aria-label": "Loading workbooks", "aria-busy": "true" },
        el("span", { class: "skeleton-bar skeleton-title" }),
        ...Array.from({ length: 6 }, () => el("div", { class: "skeleton-row" },
          el("span", { class: "skeleton-bar skeleton-icon" }), el("span", { class: "skeleton-bar skeleton-name" }),
          el("span", { class: "skeleton-bar skeleton-meta hide-sm" }), el("span", { class: "skeleton-bar skeleton-meta hide-xs" }))))));
}

/** Started with nothing to open: the workbook used last, or the first time a sample. */
async function openAtStart(): Promise<boolean> {
  if (!starting) return false;
  starting = false;
  if (location.search || appPath() !== "/") return false;
  const [books, deleted, me] = await Promise.all([api.list(), api.trash(), api.me()]);
  const last = [...books].sort((a, b) => (b.opened_at ?? b.created_at) - (a.opened_at ?? a.created_at))[0];
  if (last) { navigate(`/w/${seg(last.id)}`); return true; }
  // Someone who deleted everything knows what this is.
  if (deleted.length || me.kind !== "local" || stored(SAMPLE_KEY)) return false;
  store(SAMPLE_KEY, "1");
  await createDemo();
  return true;
}
const SAMPLE_KEY = "alephgrid-sample-shown";

async function showHome(): Promise<void> {
  await sweepUnused();
  if (!features().teams && await openAtStart()) return;
  if (!features().teams) return localHome(app, { navigate, openFile, sample: createDemo });
  document.title = "Alephgrid";
  home.scope = new URLSearchParams(location.search).get("in") ?? "all";
  // A quick load shows the list at once; a slow one shows the placeholder (no flash).
  let loaded = false;
  const here = location.href;
  const placeholder = setTimeout(() => { if (!loaded && location.href === here) app.replaceChildren(homeSkeleton()); }, 120);
  let lists;
  try {
    lists = await Promise.all([api.list(), api.spaces(), api.config(), api.trash(), api.me()]);
  } finally {
    loaded = true;
    clearTimeout(placeholder);
  }
  const [workbooks, spaces, config, trash, me] = lists;
  home.workbooks = workbooks;
  home.spaces = spaces;
  home.trash = trash;
  home.me = me;
  home.version = config.version;
  if (!["all", "starred", "recent", "trash"].includes(home.scope) && !spaces.some((s) => s.id === home.scope)) {
    home.scope = "all";
  }
  renderHome();
  // The guided tour starts by itself once: on a first visit to an empty library, for a person
  // who can add workbooks. Never under automation (navigator.webdriver: the e2e specs and the
  // screenshot script) or with ?notour; `?tour` starts it anyway (show()).
  if (tour.fresh && !tour.active && workbooks.length === 0 && me.kind !== "token" && writableSpaces().length > 0
    && !navigator.webdriver && !new URLSearchParams(location.search).has("notour")) {
    startTour();
  }
}

async function reloadHome(): Promise<void> {
  [home.workbooks, home.spaces, home.trash] = await Promise.all([api.list(), api.spaces(), api.trash()]);
  renderHome();
}

function renderHome(): void {
  const fileInput = el("input", { type: "file", hidden: true, accept: ".csv,.tsv,.txt,.parquet,.json,.jsonl,.ndjson,.gz,.xlsx,.ods",
    onchange: (e: Event) => {
      const f = (e.target as HTMLInputElement).files?.[0];
      if (f) openFile(f);
    } });

  const count = (scope: Scope) => scope === "trash" ? home.trash.length : home.workbooks.filter((w) => inScope(w, scope)).length;
  const navItem = (scope: Scope, label: string, glyph: IconName) =>
    el("button", {
      class: `nav-item${home.scope === scope ? " active" : ""}`,
      "aria-current": home.scope === scope ? "page" : false,
      onclick: () => setScope(scope),
    }, el("span", { class: "nav-icon" }, icon(glyph)), el("span", { class: "nav-label" }, label),
    el("span", { class: "nav-count" }, String(count(scope))));

  const spaceItems = home.spaces.map((sp) => {
    const item = navItem(sp.id, sp.name, "folder");
    if (readOnly(sp.role)) item.querySelector(".nav-label")?.append(el("span", { class: "role-tag" }, sp.role === "auditor" || sp.role === "commenter" ? sp.role : "view only"));
    item.addEventListener("contextmenu", (e) => { e.preventDefault(); spaceMenu(sp, e.clientX, e.clientY); });
    item.append(el("span", { class: "nav-more", role: "button", tabindex: "0", "aria-label": `${sp.name} options`, title: "Options",
      onclick: (e: MouseEvent) => { e.stopPropagation(); spaceMenu(sp, e.clientX, e.clientY); } }, icon("more", 16)));
    return item;
  });

  const sidebar = el("aside", { class: "sidebar" },
    el("div", { class: "brand big" }, brandMark(26), el("span", { class: "wordmark" }, "alephgrid")),
    features().review && home.me && (home.me.kind === "user" || home.me.kind === "local") ? el("nav", { class: "nav nav-review", "aria-label": "Review" }, reviewButton())
      : features().accounts && home.me?.kind === "user" ? el("nav", { class: "nav nav-review", "aria-label": "Mentions" }, mentionsButton()) : null,
    el("nav", { class: "nav", "aria-label": "Library" },
      navItem("all", "All workbooks", "home"),
      navItem("recent", "Recent", "clock"),
      navItem("starred", "Starred", "star"),
    ),
    el("div", { class: "nav-heading" },
      el("span", {}, "Spaces"),
      home.me?.kind === "token" ? null
        : el("button", { class: "icon-btn small", title: "New space", "aria-label": "New space", onclick: newSpace }, icon("plus", 14))),
    el("nav", { class: "nav", "aria-label": "Spaces" },
      ...spaceItems,
      home.spaces.length ? null : el("p", { class: "nav-empty" }, "You have no spaces yet. Ask an admin to add you to one."),
    ),
    el("nav", { class: "nav nav-bottom", "aria-label": "Trash" }, navItem("trash", "Trash", "trash")),
    el("div", { class: "sidebar-foot" }, themeButton(),
      features().admin && home.me && (home.me.kind === "local" || home.me.instance_admin)
        ? el("button", { class: "btn btn-ghost btn-small", type: "button", onclick: () => adminDialog() }, "Administration") : null,
      // One line also for a long version such as 0.7.0-rc.1: the rest is cut, and the tip has it all.
      el("span", { class: "muted sidebar-version", title: `v${home.version} · data stays on this server` },
        `v${home.version} · data stays on this server`)),
  );

  const spaceName = (id?: string | null) => home.spaces.find((s) => s.id === id)?.name;
  const list = el("div", { class: "wb-table", role: "table", "aria-label": "Workbooks" });

  function renderTrash(): void {
    const q = home.query.trim().toLowerCase();
    const items = home.trash.filter((w) => !q || w.name.toLowerCase().includes(q));
    if (!items.length) {
      list.replaceChildren(el("div", { class: "wb-empty" }, q ? `No deleted workbooks match “${home.query}”.`
        : "The trash is empty. Deleted workbooks stay here until you delete them forever."));
      return;
    }
    list.replaceChildren(
      el("div", { class: "wb-row wb-head trash-row", role: "row" },
        el("span", { role: "columnheader" }), el("span", { role: "columnheader" }, "Name"),
        el("span", { role: "columnheader", class: "hide-sm" }, "Contents"), el("span", { role: "columnheader", class: "hide-sm num" }, "Size"),
        el("span", { role: "columnheader", class: "hide-xs" }, "Deleted"), el("span", { role: "columnheader" })),
      ...items.map((w) => el("div", { class: "wb-row trash-row", role: "row", "data-trash-id": w.id },
        el("span", { role: "cell" }),
        el("span", { role: "cell", class: "wb-name" }, el("strong", {}, w.name)),
        el("span", { role: "cell", class: "muted hide-sm" }, describeContents(w)),
        el("span", { role: "cell", class: "muted hide-sm num" }, bytes(w.size_bytes)),
        el("span", { role: "cell", class: "muted hide-xs" }, relativeTime(w.deleted_at)),
        el("span", { role: "cell", class: "row-actions" },
          el("button", { class: "btn small", onclick: () => restoreWorkbook(w) }, "Restore"),
          el("button", { class: "btn small btn-danger", onclick: () => purgeWorkbook(w) }, "Delete forever")),
      )),
    );
  }

  function renderList(): void {
    if (home.scope === "trash") return renderTrash();
    const items = visibleWorkbooks();
    if (!items.length) {
      list.replaceChildren(el("div", { class: "wb-empty" },
        home.query ? `No workbooks match “${home.query}”. ` : home.scope === "starred" ? "Star a workbook to pin it here."
          : "No workbooks here yet. Open a file or start a new workbook.",
        home.query ? el("button", { class: "btn btn-small", type: "button", onclick: () => { home.query = ""; renderHome(); } }, "Clear search") : null));
      return;
    }
    const showSpace = ["all", "recent", "starred"].includes(home.scope) && home.spaces.length > 1;
    list.replaceChildren(
      el("div", { class: "wb-row wb-head", role: "row" },
        el("span", { role: "columnheader" }), el("span", { role: "columnheader" }, "Name"),
        el("span", { role: "columnheader", class: "hide-sm" }, "Contents"), el("span", { role: "columnheader", class: "hide-sm num" }, "Size"),
        el("span", { role: "columnheader", class: "hide-xs" }, "Opened"), el("span", { role: "columnheader", class: "hide-sm" }, "Compute"),
        el("span", { role: "columnheader" })),
      ...items.map((w) => {
        const space = showSpace ? spaceName(w.space) : undefined;
        return el("div", { class: "wb-row", role: "row" },
          el("span", { role: "cell", class: "cell-center" },
            el("button", { class: `star${w.starred ? " on" : ""}`, title: readOnly(w.role) ? "View only" : w.starred ? "Unstar" : "Star", disabled: readOnly(w.role),
              "aria-label": w.starred ? `Unstar ${w.name}` : `Star ${w.name}`, "aria-pressed": w.starred ? "true" : "false",
              onclick: () => toggleStar(w) }, icon("star", 16))),
          el("a", { role: "cell", class: "wb-name", href: `/w/${seg(w.id)}`, onclick: (e: MouseEvent) => { e.preventDefault(); navigate(`/w/${seg(w.id)}`); } },
            el("span", { class: "wb-icon" }, icon(w.summary?.tables ? "table" : "sheet")),
            el("strong", {}, w.name),
            space ? el("span", { class: "badge" }, space) : null,
            readOnly(w.role) ? el("span", { class: "badge" }, "view only") : null),
          el("span", { role: "cell", class: "muted hide-sm" }, describeContents(w)),
          el("span", { role: "cell", class: "muted hide-sm num" }, bytes(w.size_bytes)),
          el("span", { role: "cell", class: "muted hide-xs", title: w.opened_at ? shortStamp(w.opened_at * 1000) : "" }, relativeTime(w.opened_at)),
          computeCell(w),
          el("span", { role: "cell", class: "cell-center" },
            el("button", { class: "icon-btn", title: "More", "aria-label": `${w.name} options`,
              onclick: (e: MouseEvent) => workbookMenu(w, e.clientX, e.clientY) }, icon("more"))),
        );
      }),
    );
  }
  renderList();

  const search = el("input", { type: "search", class: "search", placeholder: "Search workbooks", "aria-label": "Search workbooks",
    value: home.query, oninput: (e: Event) => { home.query = (e.target as HTMLInputElement).value; renderCards(); renderList(); } });
  const sort = selectBox({ class: "sort", "aria-label": "Sort by",
    onchange: (e: Event) => { home.sort = (e.target as Select).value as SortKey; renderList(); } },
    el("option", { value: "recent" }, "Last opened"),
    el("option", { value: "name" }, "Name"),
    el("option", { value: "created" }, "Date created"),
    el("option", { value: "size" }, "Size"));
  sort.value = home.sort;

  // The few most recently opened workbooks, as cards above the full list.
  const cards = el("section", { class: "wb-cards", "aria-label": "Recently opened" });
  function renderCards(): void {
    const recent = home.scope === "trash" || home.query ? []
      : home.workbooks.filter((w) => inScope(w, home.scope) && w.opened_at)
        .sort((a, b) => (b.opened_at ?? 0) - (a.opened_at ?? 0)).slice(0, 3);
    cards.hidden = recent.length < 2;
    cards.replaceChildren(...recent.map((w) => el("a", { class: "wb-card", href: `/w/${seg(w.id)}`, title: `Open ${w.name}`,
      onclick: (e: MouseEvent) => { e.preventDefault(); navigate(`/w/${seg(w.id)}`); } },
      el("span", { class: "wb-card-preview", "aria-hidden": "true" }, icon(w.summary?.tables ? "table" : "sheet", 16)),
      el("span", { class: "wb-card-name" }, w.name, w.starred ? el("span", { class: "wb-card-star", "aria-label": "starred" }, icon("star", 12)) : null),
      el("span", { class: "wb-card-meta" }, describeContents(w)),
      el("span", { class: "wb-card-meta" }, `Opened ${relativeTime(w.opened_at)}`, spaceName(w.space) && home.spaces.length > 1 ? ` · ${spaceName(w.space)}` : ""))));
  }
  renderCards();

  const subtitle: Record<string, string> = {
    all: "Every workbook you can open. Drop a CSV, Parquet, JSON or XLSX file anywhere on this page to import it.",
    recent: "Opened in the last two weeks.",
    starred: "Workbooks you pinned with a star.",
    trash: "Deleted workbooks stay here until you delete them forever.",
  };
  const actions = home.scope === "trash"
    ? [el("button", { class: "btn btn-danger", disabled: !home.trash.length, title: home.trash.length ? false : "The trash is empty", onclick: emptyTrash }, "Empty trash")]
    : writableSpaces().length
      ? [el("button", { class: "btn btn-primary", onclick: newWorkbook }, icon("plus"), "New workbook"),
        el("button", { class: "btn", onclick: () => fileInput.click() }, icon("upload"), "Open file"),
        el("button", { class: "btn", onclick: () => templatesDialog((id) => navigate(`/w/${seg(id)}`), targetSpace()) }, "From template…")]
      : [];

  const startPanel = el("section", { class: "home-start", "aria-label": "Get started", hidden: true });
  const main = el("main", { class: "home-main" },
    el("div", { class: "home-top" },
      el("label", { class: "search-box" }, icon("search", 15), search),
      el("div", { class: "spacer" }),
      home.me ? accountButton(home.me, navigate) : null,
    ),
    // U.03a: a first run shows the way from data to a signed change, not a marketing banner.
    startPanel,
    el("div", { class: "home-head" },
      el("div", {},
        el("h2", {}, scopeTitle(home.scope)),
        el("p", { class: "muted" }, subtitle[home.scope] ?? "Workbooks in this space.")),
      el("div", { class: "home-actions" }, ...actions),
    ),
    cards,
    el("div", { class: "home-bar" },
      el("h3", {}, home.scope === "trash" ? "Deleted" : "Workbooks"),
      el("div", { class: "spacer" }),
      sort,
      fileInput,
    ),
    list,
  );

  const page = el("div", { class: "home-layout" }, sidebar, main);
  // `data-ready`: the panel has decided what to show (the guided tour waits for it).
  void fillStartPanel(startPanel, () => fileInput.click()).finally(() => { startPanel.dataset.ready = "1"; });
  page.addEventListener("dragover", (e) => { e.preventDefault(); page.classList.add("dropping"); });
  page.addEventListener("dragleave", (e) => { if (e.target === page) page.classList.remove("dropping"); });
  page.addEventListener("drop", (e) => {
    e.preventDefault();
    page.classList.remove("dropping");
    const f = e.dataTransfer?.files?.[0];
    if (f) openFile(f);
  });
  app.replaceChildren(page);
  watchCompute();
}

function setScope(scope: Scope): void {
  home.scope = scope;
  history.replaceState(null, "", homeUrl());
  renderHome();
}

async function newWorkbook(): Promise<void> {
  const spaces = writableSpaces();
  let created = "";
  const name = await untitledName();
  const v = await formDialog("New workbook", [
    { name: "name", label: "Name", value: name },
    ...(spaces.length > 1 ? [{ name: "space", label: "Space", type: "select" as const, value: targetSpace() ?? spaces[0].id,
      options: spaces.map((s) => ({ value: s.id, label: s.name })) }] : []),
  ], "Create",
  // Refused (a quota, a role): the dialog says why.
  (x) => refusal(async () => { created = (await api.create(x.name, x.space ?? targetSpace())).id; }));
  if (v && created) navigate(`/w/${seg(created)}?start=sheet`);
}

async function newSpace(): Promise<void> {
  const v = await formDialog("New space", [{ name: "name", label: "Name", placeholder: "e.g. Finance, Q4 planning",
    hint: "You become its owner and can add members." }], "Create",
    async (vals) => {
      try {
        home.scope = (await api.createSpace(vals.name)).id;
        return null;
      } catch (e) {
        return (e as Error).message;
      }
    });
  if (v) {
    history.replaceState(null, "", homeUrl());
    await reloadHome();
  }
}

function spaceMenu(sp: SpaceListing, x: number, y: number): void {
  const owner = sp.role === "owner";
  const local = home.me?.kind === "local";
  const items: MenuItem[] = [
    { label: "Rename…", disabled: !owner && "Owners only", action: async () => {
      const v = await formDialog("Rename space", [{ name: "name", label: "Name", value: sp.name }], "Rename",
        (x) => refusal(() => api.renameSpace(sp.id, x.name)));
      if (v) await reloadHome();
    } },
    { label: "New workbook here", disabled: readOnly(sp.role) && "Viewers and auditors cannot add workbooks", action: async () => navigate(`/w/${seg((await api.create(await untitledName(), sp.id)).id)}?start=sheet`) },
    { label: "Library…", action: () => libraryDialog(sp, home.workbooks.filter((w) => w.space === sp.id).map((w) => ({ id: w.id, name: w.name, role: w.role ?? undefined })),
      home.me ?? { kind: "local", instance_admin: true, orgs: [] }) },
  ];
  if (!local) {
    items.push("sep",
      { label: owner ? "Members…" : "Who has access…", action: () => membersDialog(sp, () => {}) },
      ...(owner ? [{ label: "Service tokens…", action: () => tokensDialog(sp) }] : []));
  }
  const { review, governance, warehouses } = features();
  if (owner && (review || governance || warehouses)) items.push("sep", ...(review ? [{ label: "Agent connections…", hint: "MCP · read and propose", action: () => agentsDialog(sp, home.workbooks.filter((w) => w.space === sp.id).map((w) => ({ id: w.id, name: w.name }))) }] : []),
    ...(warehouses ? [{ label: "Lake connections…", hint: "Iceberg, S3, warehouses", action: () => lakeDialog(sp) }] : []),
    ...(governance ? [{ label: "Integrations…", hint: "gateways, identities, approvals, feeds", action: () => integrationsDialog(sp, home.workbooks.filter((w) => w.space === sp.id).map((w) => ({ id: w.id, name: w.name }))) }] : []));
  if (governance && canAudit(sp.role)) items.push({ label: "Evidence pack…", hint: "receipts, changesets, decisions", action: () => evidenceDialog({ kind: "space", id: sp.id, name: sp.name }) },
    { label: "Assurance report…", hint: "signed summary for a period", action: () => assuranceDialog({ id: sp.id, name: sp.name }) });
  {
    const admin = !!home.me && home.me.kind !== "local" && isOrgAdmin(home.me, sp.org_id);
    items.push({ label: "Settings…", action: () => spaceSettingsDialog(sp, home.me ?? null,
      home.workbooks.filter((w) => w.space === sp.id).map((w) => ({ id: w.id, name: w.name, size_bytes: w.size_bytes })),
      { members: () => membersDialog(sp, () => {}), usage: admin ? () => usageDialog(sp.org_id) : null }) });
  }
  // A space with workbooks cannot be deleted: the item says so instead of a toast afterwards.
  const holding = home.workbooks.filter((w) => w.space === sp.id).length;
  items.push("sep", { label: "Delete space", danger: true,
    disabled: !owner ? "Owners only" : holding > 0 && `Move or delete its ${holding} workbook${holding === 1 ? "" : "s"} first`, action: async () => {
    if (!(await confirmDialog(`Delete space “${sp.name}”?`, "Its members and service tokens are removed.", "Delete", () => api.removeSpace(sp.id)))) return;
    if (home.scope === sp.id) home.scope = "all";
    history.replaceState(null, "", homeUrl());
    await reloadHome();
  } });
  showMenu(items, x, y);
}

async function toggleStar(w: WorkbookListing): Promise<void> {
  try {
    await api.update(w.id, { starred: !w.starred });
    await reloadHome();
  } catch (e) {
    toastError(e);
  }
}

function workbookMenu(w: WorkbookListing, x: number, y: number): void {
  const viewer = readOnly(w.role);
  const items: MenuItem[] = [
    { label: "Open", action: () => navigate(`/w/${seg(w.id)}`) },
    { label: "Open in new tab", action: () => window.open(`/w/${seg(w.id)}`, "_blank") },
    "sep",
    { label: "Rename…", disabled: viewer && "View only", action: async () => {
      const v = await formDialog("Rename workbook", [{ name: "name", label: "Name", value: w.name }], "Rename",
        (x) => refusal(() => api.update(w.id, { name: x.name })));
      if (v) await reloadHome();
    } },
    { label: "Duplicate", disabled: viewer && "View only", action: async () => {
      try {
        const copy = await api.duplicate(w.id);
        toast(`Created “${copy.name}”`, "success");
        await reloadHome();
      } catch (e) { toastError(e); }
    } },
    { label: "Move to space…", disabled: viewer ? "View only" : writableSpaces().filter((s) => s.id !== w.space).length === 0 && "No other space you can edit", action: async () => {
      const v = await formDialog(`Move “${w.name}”`, [{
        name: "space", label: "Space", type: "select", value: w.space,
        options: writableSpaces().map((s) => ({ value: s.id, label: s.name })),
      }], "Move", (x) => x.space === w.space ? null : refusal(() => api.update(w.id, { space: x.space })));
      if (v && v.space !== w.space) await reloadHome();
    } },
    { label: w.starred ? "Unstar" : "Star", disabled: viewer && "View only", action: () => toggleStar(w) },
    ...(features().governance && canAudit(w.role) ? [{ label: "Evidence pack…", action: () => evidenceDialog({ kind: "workbook", id: w.id, name: w.name }) }] : []),
    "sep",
    { label: "Delete", danger: true, disabled: viewer && "View only", action: async () => {
      if (!(await confirmDialog(`Move “${w.name}” to the trash?`, "Anyone who has it open is disconnected. You can restore it from Trash.", "Delete", () => api.remove(w.id)))) return;
      await reloadHome();
    } },
  ];
  showMenu(items, x, y);
}

async function restoreWorkbook(w: WorkbookListing): Promise<void> {
  try {
    await api.restore(w.id);
    toast(`Restored “${w.name}”`, "success");
  } catch (e) { toastError(e); }
  await reloadHome();
}

async function purgeWorkbook(w: WorkbookListing): Promise<void> {
  if (!(await confirmDialog(`Delete “${w.name}” forever?`, `Its tables and sheets (${bytes(w.size_bytes)}) are permanently removed from disk. This cannot be undone.`, "Delete", () => api.purge(w.id)))) return;
  await reloadHome();
}

async function emptyTrash(): Promise<void> {
  const n = home.trash.length;
  if (!(await confirmDialog("Empty the trash?", `${n} workbook${n === 1 ? " is" : "s are"} permanently removed from disk. This cannot be undone.`, "Delete", () => api.emptyTrash()))) return;
  await reloadHome();
}

async function openFile(file: File): Promise<void> {
  const id = await unusedWorkbook(file.name.replace(/\.[^.]+$/, ""), targetSpace());
  let result = null;
  try {
    result = await importFile(id, file);
  } catch (e) {
    toastError(e);
  }
  if (!result) {
    // The workbook was created only for this file.
    await dropUnused(id);
    return;
  }
  keepWorkbook(id);
  toast(result.kind === "table"
    ? `${counted(result.table.row_count, "row")} imported`
    : `${counted(result.sheets.length, "sheet")} imported`, "success");
  navigate(`/w/${seg(id)}`);
}

const START_HIDDEN = "alephgrid-start-hidden";

/**
 * The first run on the hub, as three steps: bring in data, connect an agent, review its first
 * change. Shown while the library is empty, and afterwards until an agent is connected to a
 * space this person owns (Hide puts it away for good in this browser). While the guided tour
 * runs it is always shown, with the buttons the tour points at.
 */
async function fillStartPanel(panel: HTMLElement, pickFile: () => void): Promise<void> {
  if (!features().review || home.scope === "trash" || home.me?.kind === "token") return;
  const touring = tour.active;
  const empty = home.workbooks.length === 0;
  let hidden = false;
  try { hidden = localStorage.getItem(START_HIDDEN) === "1"; } catch { /* storage off: show it */ }
  const owned = home.spaces.filter((s) => s.role === "owner");
  const space = owned.find((s) => s.id === home.scope) ?? owned[0];
  // An error reading connections counts as connected: never nag on a guess.
  const connected = space && !(empty && hidden)
    ? await api.agents().then((list) => list.some((c) => !c.revoked_at && owned.some((s) => s.id === c.space_id)), () => true)
    : false;
  if (!touring && !empty && (hidden || !space || connected)) return;
  const step = (n: number, done: boolean, title: string, text: string, ...actions: (HTMLElement | null)[]) =>
    el("li", { class: `start-step${done ? " done" : ""}` },
      el("span", { class: "start-num", "aria-hidden": "true" }, done ? "✓" : String(n)),
      el("span", { class: "start-text" }, el("strong", {}, title, done ? el("span", { class: "sr-only" }, " (done)") : null), el("span", {}, text)),
      el("span", { class: "start-actions" }, ...actions));
  const canAdd = writableSpaces().length > 0;
  const hide = empty || touring ? null : el("button", { class: "btn btn-ghost btn-small", type: "button", onclick: () => {
    try { localStorage.setItem(START_HIDDEN, "1"); } catch { /* */ }
    panel.hidden = true;
  } }, "Hide");
  const takeTour = canAdd && !touring ? el("button", { class: "btn btn-ghost btn-small", type: "button", onclick: () => startTour() }, "Take the tour") : null;
  panel.replaceChildren(
    el("div", { class: "home-start-head" }, el("h3", {}, "Get started"), el("span", { class: "home-start-tools" }, takeTour, hide)),
    el("ol", {},
      step(1, !empty, "Bring in data", "Open a CSV, Parquet, JSON or Excel file of any size, or start with the sample. Files stay on this server.",
        canAdd && empty ? el("button", { class: "btn btn-small", type: "button", onclick: pickFile }, "Choose a file…") : null,
        canAdd && (empty || touring) ? el("button", { class: "btn btn-small", type: "button", "data-tour": "sample-data", title: SAMPLE_ABOUT, onclick: () => createDemo() }, SAMPLE_LABEL) : null),
      step(2, connected, "Connect an agent", space
        ? `Give an MCP client such as Claude access to the workbooks in “${space.name}”. It reads them and changes them within limits. Unless a workbook is set otherwise, small changes apply at once and can be undone; deletions and large overwrites wait in Review until a person signs them off.`
        : "A space owner connects agents. Ask one to connect yours.",
        space && (!connected || touring) ? el("button", { class: "btn btn-small", type: "button", "data-tour": "agents",
          onclick: () => agentsDialog(space, home.workbooks.filter((w) => w.space === space.id).map((w) => ({ id: w.id, name: w.name }))) }, "Agent connections…") : null),
      step(3, false, "Review its first change", "Larger changes wait in Review. Approve one to apply it, or reject it.",
        el("button", { class: "btn btn-small", type: "button", onclick: () => navigate("/review") }, "Open review"))));
  panel.hidden = false;
}

async function createDemo(): Promise<void> {
  const wb = await api.create(SAMPLE_NAME, targetSpace());
  navigate(`/w/${seg(wb.id)}?demo=${SAMPLE_ROWS}&summary`);
}

toastRoom();
route();

/** The comments that name this person, with the count of those not looked at: where Review is not shown. */
function mentionsButton(): HTMLElement {
  const count = el("span", { class: "count-pill", hidden: true }), href = "/review?show=mentions";
  mentionApi.list().then((mentions) => {
    const unseen = mentions.filter((m) => !m.seen).length;
    count.textContent = String(unseen);
    count.hidden = !unseen;
  }).catch(() => {});
  return el("a", { class: "nav-item", href, onclick: (e: MouseEvent) => { e.preventDefault(); navigate(href); } },
    el("span", { class: "nav-icon" }, icon("comment")), el("span", { class: "nav-label" }, "Mentions"), count);
}

/** The way into review, first in the sidebar: always there, with the count of changes waiting. */
function reviewButton(): HTMLElement {
  const count = el("span", { class: "count-pill", hidden: true });
  const btn = el("a", { class: "nav-item review-btn", href: "/review", "data-tour": "review", onclick: (e: MouseEvent) => { e.preventDefault(); navigate("/review"); } },
    el("span", { class: "nav-icon" }, icon("review")), el("span", { class: "nav-label" }, "Review"), count);
  Promise.all([changesetApi.inbox(), mentionApi.list().catch(() => [])]).then(([changes, mentions]) => {
    const items = [...changes, ...mentions.filter((m) => !m.seen)];
    if (!items.length) return;
    count.textContent = String(items.length);
    count.hidden = false;
  }).catch(() => {});
  return btn;
}
