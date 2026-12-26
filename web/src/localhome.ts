// The home screen without accounts: ways to start, the workbooks on this computer, agents and
// data sources. No spaces, no people, no server states; those belong to the hub in main.ts.

import { api, downloadFile, seg, type Me, type SpaceListing } from "./api";
import { appPath } from "./base";
import { bytes, exportSays, formatCompact, formatCount, shortDay, shortStamp } from "./format";
import { brandMark, icon, type IconName } from "./icons";
import { IMPORT_ACCEPT } from "./importer";
import type { WorkbookPreview } from "./protocol";
import { agentSetup, connectPopover, liveAgents } from "./shell/connect";
import { selectBox } from "./shell/dropdown";
import { getData, savedKinds, sourceStatus } from "./shell/getdata";
import { thumbnail } from "./shell/thumbnail";
import { untitledName, unusedWorkbook } from "./newworkbook";
import { SAMPLE_ABOUT, SAMPLE_LABEL, SAMPLE_NAME, SAMPLE_ROWS } from "./sample";
import { store, stored } from "./storage";
import { templatesDialog } from "./templates";
import { themeButton } from "./theme";
import { assistantSettings } from "./shell/assistantsettings";
import type { WorkbookListing } from "./types";
import { confirmDialog, el, formDialog, refusal, showMenu, toast, toastError, type MenuItem } from "./ui";

interface LocalHomeHost {
  navigate(path: string): void;
  openFile(file: File): Promise<void>;
  /** Makes the sample workbook and opens it. */
  sample(): Promise<void>;
}

type Sort = "opened" | "name" | "size";
type Layout = "grid" | "list";

/** What the person chose on this page; it stays while the list is read again. */
interface Choices { query: string; sort: Sort; layout: Layout }

interface Lists { books: WorkbookListing[]; deleted: WorkbookListing[]; me: Me; spaces: SpaceListing[]; config: Awaited<ReturnType<typeof api.config>> | null; kinds: string[] }

const LAYOUT_KEY = "alephgrid-home-layout";
const SORT_KEY = "alephgrid-home-sort";
const READ_ONLY = "This window can only read";
const GUIDE = "https://github.com/alephgrid/alephgrid/blob/main/docs/MCP.md";
/** One worksheet of an Excel file holds this many rows. */
const EXCEL_ROWS = 1_048_575;

const used = (w: WorkbookListing) => Math.max(w.opened_at ?? 0, w.updated_at ?? 0, w.created_at);
const ORDER: Record<Sort, (a: WorkbookListing, b: WorkbookListing) => number> = {
  opened: (a, b) => used(b) - used(a),
  name: (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }),
  size: (a, b) => b.size_bytes - a.size_bytes,
};

function ago(secs?: number): string {
  if (!secs) return "Never";
  const s = Date.now() / 1000 - secs;
  if (s < 60) return "Just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)} h ago`;
  if (s < 86_400 * 7) return `${Math.floor(s / 86_400)} d ago`;
  return shortDay(secs * 1000);
}

function contents(w: WorkbookListing): string {
  const { sheets = 0, rows = 0 } = w.summary ?? {};
  return [sheets ? `${sheets} sheet${sheets === 1 ? "" : "s"}` : "Empty", rows ? `${formatCompact(rows)} rows` : ""].filter(Boolean).join(" · ");
}

/** Pictures already read, by workbook and its last change. */
const pictures = new Map<string, WorkbookPreview>();

export async function localHome(app: HTMLElement, host: LocalHomeHost): Promise<void> {
  const layout = stored(LAYOUT_KEY), sort = stored(SORT_KEY);
  await show(app, host, { query: "", layout: layout === "list" ? "list" : "grid", sort: sort === "name" || sort === "size" ? sort : "opened" });
}

async function show(app: HTMLElement, host: LocalHomeHost, choices: Choices, focus?: string): Promise<void> {
  document.title = "Alephgrid";
  const here = location.href;
  const [books, deleted, me, spaces, config] = await Promise.all([api.list(), api.trash(), api.me(), api.spaces().catch(() => []), api.config().catch(() => null)]);
  const kinds = spaces[0] ? (await savedKinds(spaces[0].id)).map((c) => c.kind) : [];
  // Another page may have been opened while the lists loaded.
  if (location.href !== here || appPath() !== "/") return;
  draw(app, host, { books, deleted, me, spaces, config, kinds }, choices, focus);
}

function draw(app: HTMLElement, host: LocalHomeHost, { books, deleted, me, spaces, config, kinds }: Lists, choices: Choices, focus?: string): void {
  const canEdit = me.kind !== "local_reader";
  const trash = new URLSearchParams(location.search).get("in") === "trash";
  const space = spaces[0]?.id;
  const reload = (focused?: string) => show(app, host, choices, focused).catch(toastError);
  /** Runs a change, says what went wrong, and shows the list as it now is. */
  const act = (f: () => Promise<unknown>, focused?: string) => async () => {
    try { await f(); } catch (e) { toastError(e); }
    await reload(focused);
  };
  const go = (path: string) => (e: MouseEvent) => {
    if (e.metaKey || e.ctrlKey || e.shiftKey) return;
    e.preventDefault();
    host.navigate(path);
  };
  /** Runs once at a time, with the button off meanwhile. */
  const once = (run: () => Promise<unknown> | void) => async (e: Event) => {
    const b = e.currentTarget as HTMLButtonElement;
    b.disabled = true;
    try { await run(); } catch (err) { toastError(err); } finally { b.disabled = !canEdit; }
  };

  const picker = el("input", { type: "file", hidden: true, accept: IMPORT_ACCEPT, onchange: () => {
    const f = picker.files?.[0];
    picker.value = "";
    if (f) void host.openFile(f).catch(toastError);
  } });
  const blank = async (query: string) => host.navigate(`/w/${seg((await api.create(await untitledName())).id)}?${query}`);
  /** Get data in a new workbook, which goes again unless something is added to it. */
  const blankFor = async (query: string) => host.navigate(`/w/${seg(await unusedWorkbook(await untitledName()))}?${query}`);
  const sample = async () => {
    const have = [...books].sort(ORDER.opened).find((w) => w.name === SAMPLE_NAME && (w.summary?.rows ?? 0) >= SAMPLE_ROWS);
    if (have) host.navigate(`/w/${seg(have.id)}`); else await host.sample();
  };

  // ------------------------------------------------------------- start

  const status = sourceStatus(config, kinds);
  const databases = status.on.filter((s) => s.id !== "file" && s.id !== "paste").map((s) => s.label);
  const tile = (glyph: IconName, title: string, line: string, run: () => Promise<unknown> | void, more: Record<string, unknown> = {}) =>
    el("button", { class: "hm-tile", type: "button", disabled: !canEdit, title: canEdit ? false : READ_ONLY, onclick: once(run), ...more },
      icon(glyph, 20), el("span", { class: "hm-tile-text" }, el("strong", {}, title), el("span", {}, line)));
  const start = () => el("section", { class: "hm-start", "aria-label": "Start" },
    tile("plus", "Blank workbook", "Start from an empty sheet", () => blank("start=sheet")),
    tile("upload", "Open a file", "CSV, Parquet, JSON or Excel", () => picker.click()),
    tile("database", "Get data", databases.length ? `${databases[0]}, SQL or pasted rows` : "SQL or pasted rows", () => blankFor("start=data")),
    tile("sheet", SAMPLE_LABEL, SAMPLE_ABOUT, sample, { "data-tour": "sample-data" }));

  // ------------------------------------------------------------- workbooks

  const menu = (w: WorkbookListing, x: number, y: number, above?: number) => {
    const no = !canEdit && READ_ONLY;
    const rows = w.summary?.rows ?? 0;
    const items: MenuItem[] = [
      { label: "Open", action: () => host.navigate(`/w/${seg(w.id)}`) },
      { label: "Open in new tab", action: () => window.open(`/w/${seg(w.id)}`, "_blank") },
      "sep",
      { label: "Rename…", disabled: no, action: async () => {
        if (await formDialog("Rename workbook", [{ name: "name", label: "Name", value: w.name }], "Rename", (v) => refusal(() => api.update(w.id, { name: v.name })))) await reload(w.id);
      } },
      { label: "Duplicate", disabled: no, action: act(async () => { toast(`Created “${(await api.duplicate(w.id)).name}”`, "success"); }, w.id) },
      { label: "Export Excel workbook (.xlsx)", disabled: !w.summary?.sheets ? "Empty" : rows > EXCEL_ROWS && "Too many rows", action: async () => {
        toast(`Preparing “${w.name}.xlsx”…`, "info", Infinity);
        try {
          const file = await api.prepareXlsx(w.id, true), said = exportSays(file);
          await downloadFile(api.downloadUrl(w.id, file.download), file.file_name);
          toast(said.text, said.cut ? "info" : "success", said.cut ? Infinity : undefined);
        } catch (e) { toastError(e); }
      } },
      "sep",
      { label: "Delete…", danger: true, disabled: no, action: async () => {
        if (!(await confirmDialog(`Delete “${w.name}”?`, "It moves to Deleted workbooks, where you can restore it.", "Delete", () => api.remove(w.id)))) return;
        toast(`Deleted “${w.name}”`, "info", 8000, { label: "Undo", run: act(() => api.restore(w.id), w.id) });
        await reload();
      } },
    ];
    showMenu(items, x, y, { label: `${w.name} options`, above });
  };
  const underneath = (w: WorkbookListing, at: HTMLElement) => {
    const r = at.getBoundingClientRect();
    menu(w, r.left, r.bottom + 4, r.top - 4);
  };
  const more = (w: WorkbookListing) => el("button", { class: "icon-btn hm-more", type: "button", title: "More", "aria-label": `${w.name} options`, "aria-haspopup": "menu",
    onclick: (e: MouseEvent) => underneath(w, e.currentTarget as HTMLElement) }, icon("more"));
  const link = (w: WorkbookListing) => el("a", { class: "hm-open", href: `/w/${seg(w.id)}`, title: w.name, "data-id": w.id, onclick: go(`/w/${seg(w.id)}`), onkeydown: (e: KeyboardEvent) => {
    if (e.key !== "ContextMenu" && !(e.key === "F10" && e.shiftKey)) return;
    e.preventDefault();
    underneath(w, e.currentTarget as HTMLElement);
  } }, w.name);
  const pressed = (w: WorkbookListing) => (e: MouseEvent) => { e.preventDefault(); menu(w, e.clientX, e.clientY); };
  const opened = (w: WorkbookListing) => (w.opened_at ? shortStamp(w.opened_at * 1000) : false);

  // Pictures are read when their card comes into view, and never hold up the list.
  const waiting = new Map<Element, WorkbookListing>();
  const seen = new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries) {
      const w = waiting.get(target);
      if (!isIntersecting || !w) continue;
      waiting.delete(target);
      seen.unobserve(target);
      const key = `${w.id}:${w.updated_at}`;
      void api.thumbnail(w.id).catch(() => undefined).then((p) => {
        // Only a picture is remembered: a workbook without one gets it once it was opened.
        if (p) pictures.set(key, p);
        picture(target as HTMLElement, p);
      });
    }
  }, { rootMargin: "200px" });
  /** `null`: the server has no picture yet. `undefined`: it could not be asked. */
  const picture = (box: HTMLElement, p: WorkbookPreview | null | undefined) => {
    box.classList.remove("hm-loading");
    box.replaceChildren(p ? thumbnail(p) : el("span", { class: "hm-nopicture" }, icon("sheet", 20), el("span", {}, p === null ? "Open it once to see its first rows here" : "No preview")));
  };
  const card = (w: WorkbookListing) => {
    const shot = el("div", { class: "hm-shot", "aria-hidden": "true" });
    const known = pictures.get(`${w.id}:${w.updated_at}`);
    if (known) picture(shot, known);
    else if (!w.summary?.sheets) shot.replaceChildren(thumbnail({ sheet: "", rows: [] }));
    else { shot.classList.add("hm-loading"); waiting.set(shot, w); seen.observe(shot); }
    return el("li", { class: "hm-card", oncontextmenu: pressed(w) }, shot,
      el("div", { class: "hm-card-text" },
        el("div", { class: "hm-card-name" }, link(w), more(w)),
        el("span", { class: "hm-meta" }, contents(w)),
        el("span", { class: "hm-meta", title: opened(w) }, `${bytes(w.size_bytes)} · ${ago(w.opened_at)}`)));
  };

  const head = (...cells: string[]) => el("div", { class: "lh-row lh-head", role: "row" },
    ...cells.map((c, i) => el("span", { role: "columnheader", class: ["", "lh-what", "lh-size", "lh-when", ""][i] }, c || el("span", { class: "sr-only" }, "Actions"))));
  const row = (w: WorkbookListing) => el("div", { class: "lh-row", role: "row", oncontextmenu: pressed(w) },
    el("span", { role: "cell", class: "lh-name" }, icon("sheet"), link(w)),
    el("span", { role: "cell", class: "lh-what" }, contents(w)),
    el("span", { role: "cell", class: "lh-size" }, bytes(w.size_bytes)),
    el("span", { role: "cell", class: "lh-when", title: opened(w) }, ago(w.opened_at)),
    el("span", { role: "cell", class: "lh-more" }, more(w)));

  const area = el("div", { class: "hm-area" });
  /** Arrows move between workbooks: over the cards in both directions, in the list up and down. */
  area.addEventListener("keydown", (e) => {
    const all = [...area.querySelectorAll<HTMLElement>(".hm-open")];
    const i = all.indexOf(e.target as HTMLElement);
    if (i < 0 || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
    const top = (a: HTMLElement) => Math.round((a.closest(".hm-card, .lh-row") ?? a).getBoundingClientRect().top);
    const across = Math.max(1, all.filter((a) => top(a) === top(all[0])).length);
    const to = { ArrowRight: across > 1 ? i + 1 : i, ArrowLeft: across > 1 ? i - 1 : i, ArrowDown: i + across, ArrowUp: i - across, Home: 0, End: all.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    // Down from the last full row goes to the last card of a shorter one.
    const next = all[to] ?? (e.key === "ArrowDown" && Math.floor(i / across) < Math.floor((all.length - 1) / across) ? all[all.length - 1] : null);
    next?.focus();
    next?.closest(".hm-card, .lh-row")?.scrollIntoView({ block: "nearest" });
  });

  const count = el("span", { class: "hm-count" });
  const said = el("span", { class: "sr-only", role: "status" });
  const search = el("input", { type: "search", class: "hm-search", placeholder: "Search", "aria-label": "Search workbooks", "aria-keyshortcuts": "/", value: choices.query,
    oninput: () => { choices.query = search.value; fill(); },
    onkeydown: (e: KeyboardEvent) => { if (e.key === "Escape" && search.value) { e.preventDefault(); clear(); } } });
  const clear = () => { choices.query = search.value = ""; fill(); search.focus(); };

  function fill(): void {
    seen.disconnect();
    waiting.clear();
    const q = choices.query.trim().toLowerCase();
    const found = books.filter((w) => w.name.toLowerCase().includes(q)).sort(ORDER[choices.sort]);
    count.textContent = q ? `${formatCount(found.length)} of ${formatCount(books.length)}` : formatCount(books.length);
    said.textContent = q ? `${found.length} workbook${found.length === 1 ? "" : "s"} found` : "";
    area.replaceChildren(
      !books.length ? el("div", { class: "hm-empty" }, el("strong", {}, "No workbooks yet"), el("p", {}, canEdit ? "Start with one of the tiles above, or drop a file anywhere on this page." : "Workbooks made here show up in this place."))
        : !found.length ? el("div", { class: "hm-none" }, el("span", {}, `No workbook is named like “${choices.query.trim()}”.`), el("button", { class: "btn btn-small", type: "button", onclick: clear }, "Clear search"))
        : choices.layout === "grid" ? el("ul", { class: "hm-cards", "aria-label": "Workbooks" }, ...found.map(card))
        : el("div", { class: "lh-table", role: "table", "aria-label": "Workbooks" }, head("Name", "Contents", "Size", "Opened", ""), el("div", { class: "lh-body", role: "rowgroup" }, ...found.map(row))));
  }

  const toggle = el("div", { class: "hm-toggle", role: "group", "aria-label": "Show as" });
  const drawToggle = () => toggle.replaceChildren(...([["grid", "cards", "Cards"], ["list", "list", "List"]] as const).map(([value, glyph, label]) =>
    el("button", { type: "button", title: label, "aria-label": label, "aria-pressed": choices.layout === value ? "true" : "false", onclick: () => {
      choices.layout = value;
      store(LAYOUT_KEY, value);
      drawToggle();
      fill();
      toggle.querySelector<HTMLElement>('[aria-pressed="true"]')?.focus();
    } }, icon(glyph))));

  const workbooks = () => {
    const sort = selectBox({ class: "hm-sort", "aria-label": "Sort workbooks", onchange: () => { choices.sort = sort.value as Sort; store(SORT_KEY, sort.value); fill(); } },
      el("option", { value: "opened" }, "Last opened"), el("option", { value: "name" }, "Name"), el("option", { value: "size" }, "Size"));
    sort.value = choices.sort;
    drawToggle();
    fill();
    return el("section", { class: "hm-books", "aria-labelledby": "hm-books" },
      el("div", { class: "hm-head" }, el("h2", { id: "hm-books" }, "Workbooks", books.length ? el("span", { class: "sr-only" }, ", ") : null, books.length ? count : null),
        canEdit ? el("button", { class: "btn", type: "button", onclick: () => templatesDialog((id) => host.navigate(`/w/${seg(id)}`), space ?? null) }, "From template…") : null,
        ...(books.length ? [el("div", { class: "hm-find" }, icon("search"), search, el("kbd", { "aria-hidden": "true" }, "/")), sort, toggle] : [])),
      said, area);
  };

  // ------------------------------------------------------------- agents and data

  const agents = () => {
    const keys = el("button", { class: "btn btn-ghost btn-small", type: "button", hidden: true, "aria-haspopup": "dialog", "aria-expanded": "false" });
    const count = async () => {
      const n = (await liveAgents(space!)).length;
      keys.hidden = !n;
      keys.textContent = `${n} key${n === 1 ? "" : "s"} in use`;
    };
    keys.addEventListener("click", () => connectPopover(keys, space!, { changed: () => void count() }));
    const panel: HTMLElement = el("section", { class: "hm-panel", "aria-labelledby": "hm-agents" });
    const { tabs, setup } = agentSetup(space!, { disabled: !canEdit && READ_ONLY, near: () => panel, made: () => void count() });
    panel.append(
      el("div", { class: "hm-panel-head" }, el("h2", { id: "hm-agents" }, "Work with an agent"), keys,
        el("a", { class: "lh-link", href: GUIDE, target: "_blank", rel: "noopener noreferrer" }, "Agent guide")),
      el("p", {}, "Your agent can read these workbooks. Unless you set a workbook otherwise, small changes apply at once and can be undone; deletions and large overwrites wait for you."),
      tabs, setup);
    void count();
    return panel;
  };

  const sources = () => {
    const open = (id: string) => () => (id === "file" ? picker.click() : blankFor(`start=data&source=${encodeURIComponent(id)}`));
    return el("section", { class: "hm-panel", "aria-labelledby": "hm-sources" },
      el("div", { class: "hm-panel-head" }, el("h2", { id: "hm-sources" }, "Data sources")),
      el("p", {}, "Choose one to open it in a new workbook."),
      el("ul", { class: "hm-sources" }, ...status.on.map((s) => el("li", {},
        el("button", { type: "button", disabled: !canEdit, title: canEdit ? false : READ_ONLY, onclick: once(open(s.id)) }, icon(s.icon), el("strong", {}, s.label), el("span", {}, s.about))))),
      status.setup && space ? el("button", { class: "btn btn-small hm-setup", type: "button", "aria-haspopup": "dialog", onclick: () => getData({ workbook: "", space, setup: true, added: () => {} }) },
        `${status.setup} more, set up by the server owner`) : null);
  };

  // ------------------------------------------------------------- the page

  const deletedRow = (w: WorkbookListing) => el("div", { class: "lh-row lh-deleted", role: "row" },
    el("span", { role: "cell", class: "lh-name" }, icon("sheet"), el("span", {}, w.name)),
    el("span", { role: "cell", class: "lh-what" }, contents(w)),
    el("span", { role: "cell", class: "lh-size" }, bytes(w.size_bytes)),
    el("span", { role: "cell", class: "lh-when" }, ago(w.deleted_at)),
    el("span", { role: "cell", class: "lh-more" },
      el("button", { class: "btn btn-small", type: "button", disabled: !canEdit, "aria-label": `Restore ${w.name}`, onclick: act(() => api.restore(w.id)) }, "Restore"),
      el("button", { class: "btn btn-small btn-danger-line", type: "button", disabled: !canEdit, "aria-label": `Delete ${w.name} forever`, onclick: async () => {
        if (await confirmDialog(`Delete “${w.name}” forever?`, `It is removed from disk (${bytes(w.size_bytes)}). This cannot be undone.`, "Delete", () => api.purge(w.id))) await reload();
      } }, "Delete forever")));

  const body = trash ? [
    el("div", { class: "hm-head" }, el("h1", {}, "Deleted workbooks"), el("a", { class: "lh-link", href: "/", onclick: go("/") }, "Back to workbooks")),
    deleted.length
      ? el("div", { class: "lh-table", role: "table", "aria-label": "Deleted workbooks" }, head("Name", "Contents", "Size", "Deleted", ""), ...deleted.map(deletedRow))
      : el("p", { class: "hm-none" }, "Nothing here."),
  ] : [
    el("h1", { class: "sr-only" }, "Home"),
    start(),
    workbooks(),
    el("div", { class: "hm-panels" }, space ? agents() : null, sources()),
    el("footer", { class: "hm-foot" },
      books.length ? el("span", {}, `${bytes(books.reduce((n, w) => n + w.size_bytes, 0))} in ${formatCount(books.length)} workbook${books.length === 1 ? "" : "s"}`) : null,
      books.length && canEdit ? el("span", {}, "Drop a file anywhere to open it") : null,
      deleted.length ? el("a", { class: "lh-link", href: "/?in=trash", onclick: go("/?in=trash") }, `Deleted workbooks (${deleted.length})`) : null,
      config ? el("span", { class: "hm-version" }, `Alephgrid ${config.version}`) : null),
  ];

  const page = el("div", { class: "home-local" },
    el("header", { class: "appbar" },
      el("span", { class: "lh-brand" }, brandMark(20), "Alephgrid"),
      el("div", { class: "spacer" }),
      config?.assistant && canEdit ? el("button", { class: "btn btn-small btn-ghost", type: "button", title: "The assistant’s key and model", onclick: () => void assistantSettings() }, "Assistant") : null, themeButton()),
    el("main", { class: "lh-main" }, ...body.filter((x) => x !== null)),
    el("div", { class: "hm-drop", "aria-hidden": "true" }, el("span", {}, icon("upload", 20), "Drop to open in a new workbook")),
    picker);
  const hasFile = (e: DragEvent) => !!e.dataTransfer?.types.includes("Files");
  page.addEventListener("dragover", (e) => { if (!hasFile(e)) return; e.preventDefault(); if (canEdit) page.classList.add("dropping"); });
  page.addEventListener("dragleave", (e) => { if (!page.contains(e.relatedTarget as Node)) page.classList.remove("dropping"); });
  page.addEventListener("drop", (e) => {
    if (!hasFile(e)) return;
    e.preventDefault();
    page.classList.remove("dropping");
    const f = e.dataTransfer?.files?.[0];
    if (f && canEdit) void host.openFile(f).catch(toastError);
  });
  const slash = (e: KeyboardEvent) => {
    if (!page.isConnected) { document.removeEventListener("keydown", slash); return; }
    const at = e.target as HTMLElement | null;
    if (e.key !== "/" || e.metaKey || e.ctrlKey || e.altKey || !search.isConnected || at?.closest("input, textarea, [contenteditable], .backdrop, .menu, .connect-popover")) return;
    e.preventDefault();
    search.focus();
    search.select();
  };
  document.addEventListener("keydown", slash);
  app.replaceChildren(page);
  if (focus) page.querySelector<HTMLElement>(`.hm-open[data-id="${CSS.escape(focus)}"]`)?.focus();
}
