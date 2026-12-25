// Get data: the one door for bringing data into a workbook. Sources down the left, the chosen
// one at the right, one button at the foot. A file is read by importer.ts; a database is read
// by the server into a Table that stays connected (read-only, refreshed on request) or becomes
// an ordinary copy. What was typed as a password or key goes to the server once, is sealed
// there, and is not kept in the page.

import { api, type SpaceListing } from "../api";
import { formatCount } from "../format";
import { icon, type IconName } from "../icons";
import { filePane, IMPORT_ACCEPT, type Pane, type PaneFrame } from "../importer";
import { features, sourceShown } from "../features";
import { lakeApi } from "../lake";
import type { Imported, SourceEntry, SourcePreview } from "../protocol";
import { KIND_LABEL, plainSourceError, SHEETS, sourcesApi, type LinkConnection } from "../sources";
import { edges, el, markInvalid, moreBelow, openModal, toast } from "../ui";
import { copyButton } from "./connect";
import { selectBox } from "./dropdown";

/** What came in: an imported file, or a table read from a source. */
export type Added = { from: string; imported: Imported } | { from: string; table: string; rows: number; live: boolean };

export interface GetDataOptions {
  workbook: string;
  /** The source to show first; the file by default. */
  source?: string;
  /** Without a workbook: only what needs setup, to read about. Nothing can be added. */
  setup?: boolean;
  /** The workbook's space, where connections are kept. Without it only files are offered. */
  space?: string;
  /** Files already chosen or dropped: the first one's preview opens at once. */
  files?: File[];
  /** Opens the SQL workspace; left out when SQL is off. */
  sql?: () => void;
  added: (a: Added) => void | Promise<void>;
  /** The dialog is gone and nothing more will be added. */
  closed?: () => void;
}

// ------------------------------------------------------------- connection forms

interface FieldSpec {
  /** A setting of the connection; `secret:x` is sealed on the server. */
  name: string;
  label: string;
  /** Twelfths of the row. */
  span: number;
  placeholder?: string;
  value?: string;
  optional?: boolean;
  secret?: boolean;
  lines?: number;
  options?: [string, string][];
  /** Shown only when `auth` has this value. */
  auth?: string;
}

/** What a database asks for that the server signs in to with a user and a password. */
const databaseFields = (port: string, host: string, database: string): FieldSpec[] => [
  { name: "host", label: "Host", span: 5, placeholder: host },
  { name: "database", label: "Database", span: 5, placeholder: database },
  { name: "port", label: "Port", span: 2, placeholder: port, optional: true },
  { name: "user", label: "User", span: 5, placeholder: "readonly" },
  { name: "secret:secret", label: "Password", span: 5, secret: true, optional: true },
  { name: "sslmode", label: "Encryption", span: 2, value: "verify-full", options: [["verify-full", "On"], ["disable", "Off"]] },
  { name: "ca_cert", label: "Server certificate (optional)", span: 12, lines: 2, optional: true, placeholder: "Only if your database uses its own certificate: paste it here (PEM file text)." },
];

/** The sources a person can connect here, and what the server needs to read them. */
const FORMS: Record<string, { about: string; fields: FieldSpec[]; name: (v: Record<string, string>) => string }> = {
  postgres: {
    about: "Reads a table or a view.",
    name: (v) => `${v.database} on ${v.host}`,
    fields: databaseFields("5432", "db.example.com", "analytics"),
  },
  mysql: {
    about: "Reads a table or a view from MySQL or MariaDB. Read-only: nothing is written back to the database.",
    name: (v) => `${v.database} on ${v.host}`,
    fields: databaseFields("3306", "db.example.com", "shop"),
  },
  redshift: {
    about: "Reads a table or a view. Read-only: nothing is written back to the cluster. This source is new and has not been tried with a real cluster yet.",
    name: (v) => `${v.database} on ${v.host}`,
    fields: databaseFields("5439", "name.id.region.redshift.amazonaws.com", "dev"),
  },
  snowflake: {
    about: "Reads a table or a view.",
    name: (v) => `${v.database} on ${v.account}`,
    fields: [
      { name: "account", label: "Account", span: 6, placeholder: "orgname-account" },
      { name: "database", label: "Database", span: 6 },
      { name: "warehouse", label: "Warehouse", span: 6 },
      { name: "role", label: "Role (optional)", span: 6, optional: true },
      { name: "user", label: "User", span: 6 },
      { name: "auth", label: "Sign in with", span: 6, value: "pat", options: [["pat", "Access token"], ["key_pair", "Private key"]] },
      { name: "secret:token", label: "Access token", span: 12, secret: true, auth: "pat" },
      { name: "secret:secret", label: "Private key (PEM, without a passphrase)", span: 12, secret: true, lines: 4, auth: "key_pair" },
    ],
  },
  bigquery: {
    about: "Reads a table or a view.",
    name: (v) => v.project,
    fields: [
      { name: "project", label: "Project", span: 8, placeholder: "my-project-123" },
      { name: "location", label: "Location", span: 4, placeholder: "US", optional: true },
      { name: "secret:secret", label: "Service account key (JSON)", span: 12, secret: true, lines: 4 },
    ],
  },
  adbc: {
    about: "Connects through a driver set up for this app (ADBC). Only an administrator can add a connection.",
    name: (v) => `${v.database || v.driver} on ${v.host}`,
    fields: [
      // The choices are the server's list (`drivers`); a name is all that is ever sent.
      { name: "driver", label: "Driver", span: 12, options: [] },
      { name: "host", label: "Host", span: 5, placeholder: "db.example.com" },
      { name: "database", label: "Database or catalog", span: 5, optional: true },
      { name: "port", label: "Port", span: 2, optional: true },
      { name: "user", label: "User", span: 5, optional: true },
      { name: "secret:secret", label: "Password", span: 7, secret: true, optional: true },
      { name: "sslmode", label: "Encryption", span: 5, value: "verify-full", options: [["verify-full", "On"], ["disable", "Off"]] },
    ],
  },
  s3: {
    about: "Reads Parquet files from a bucket.",
    name: (v) => (v.prefix ? `${v.bucket}/${v.prefix}` : v.bucket),
    fields: [
      { name: "bucket", label: "Bucket", span: 5 },
      { name: "prefix", label: "Folder (optional)", span: 4, placeholder: "events/", optional: true },
      { name: "region", label: "Region", span: 3, placeholder: "us-east-1" },
      { name: "secret:key_id", label: "Access key id", span: 5, secret: true },
      { name: "secret:secret", label: "Secret access key", span: 7, secret: true },
      { name: "endpoint", label: "Endpoint (optional)", span: 12, optional: true, placeholder: "Only for a service other than AWS: https://…" },
    ],
  },
};

const KIND_ICON: Record<string, IconName> = { postgres: "database", mysql: "database", redshift: "database", adbc: "database", snowflake: "database", bigquery: "database", salesforce: "database", google_sheets: "sheet", excel_online: "sheet", s3: "file" };
/** A source this server has but does not offer yet: what it does, and what turns it on. Only
 *  words: nothing is asked for here, and nothing here changes the server. */
interface Setup {
  label: string;
  icon: IconName;
  about: string;
  /** The words on the command line that turn it on. */
  flag?: string;
  /** What comes before the command, when it is not the usual sentence. */
  how?: string;
  /** What to know after it. */
  then?: string;
  doc: string;
}
interface Source { id: string; label: string; icon: IconName }

/** What Get data offers on this server. `kinds`: those of the space's saved connections. */
function offered(space: boolean, kinds: string[], drivers: number, sql: boolean): Source[] {
  return [
    { id: "file", label: "File", icon: "file" },
    ...(space ? [...new Set([...Object.keys(FORMS), ...kinds])].filter((k) => KIND_LABEL[k] && (k === "adbc" ? drivers > 0 : sourceShown(k))).map((k) => ({ id: k, label: KIND_LABEL[k], icon: KIND_ICON[k] })) : []),
    ...(sql ? [{ id: "sql", label: "SQL query", icon: "query" as const }] : []),
    { id: "paste", label: "Paste", icon: "sheet" },
  ];
}

/** What this server has but does not offer yet, by the id of its tab. */
function needsSetup(ready: Source[], protocols: string[]): Map<string, Setup> {
  const out = new Map<string, Setup>();
  for (const [p, s] of Object.entries(ADBC_SETUP)) if (!protocols.includes(p)) out.set(`adbc-${p}`, s);
  for (const [k, s] of Object.entries(KIND_SETUP)) {
    if (!ready.some((r) => r.id === k)) out.set(k, sourceShown(k) ? { ...s, flag: undefined } : s);
  }
  return out;
}

type ServerSources = { features?: string[]; adbc_drivers?: { name: string; protocol: string }[] } | null;
const allowedDrivers = (config: ServerSources) => (config?.features?.includes("adbc") ? config.adbc_drivers ?? [] : []);
const FILES = "CSV, Parquet, Arrow, JSON or Excel";

/** The sources of data this server has turned on, each with what it reads, and how many more
 *  need setup: the lists of the dialog, for the home page. */
export function sourceStatus(config: ServerSources, kinds: string[]): { on: (Source & { about: string })[]; setup: number } {
  const drivers = allowedDrivers(config);
  const ready = offered(true, kinds, drivers.length, features().sql);
  const about = (id: string) => (id === "file" ? `${FILES}.` : id === "paste" ? "Cells or lines of CSV you copied." : FORMS[id]?.about.split(". ")[0].replace(/\.?$/, ".") ?? "Reads from a saved connection.");
  return {
    // A query asks the tables a workbook has: it brings nothing in from outside.
    on: ready.filter((s) => s.id !== "sql").map((s) => ({ ...s, about: about(s.id) })),
    setup: needsSetup(ready, drivers.map((d) => d.protocol)).size + (features().sql ? 0 : 1),
  };
}

const REPOSITORY = "https://github.com/alephgrid/alephgrid/blob/main";
const START = "The person who runs this server turns it on by starting it with:";
const IN_LAKE = "On the home page, an owner of this space chooses Lake connections in the menu of the space and adds the connection there. Then it shows here.";
const OWN_PATH = "Put in a name of your own and the full path of your driver. A driver is code that runs inside the server, so use one you trust.";
const WAREHOUSES = "--features warehouses";
/** By the protocol of the driver (`--adbc-driver NAME=PROTOCOL:PATH`). */
const ADBC_SETUP: Record<string, Setup> = {
  postgresql: { label: "ADBC PostgreSQL", icon: "database", about: "Reads tables from a PostgreSQL database through an ADBC driver, as Arrow data.",
    flag: "--adbc-driver warehouse=postgresql:/opt/adbc/libadbc_driver_postgresql.so", then: OWN_PATH, doc: "docs/ADBC_AND_ARROW.md" },
  flight_sql: { label: "ADBC Flight SQL", icon: "database", about: "Reads tables from a database that speaks Arrow Flight SQL, through an ADBC driver.",
    flag: "--adbc-driver lake=flight_sql:/opt/adbc/libadbc_driver_flightsql.so", then: OWN_PATH, doc: "docs/ADBC_AND_ARROW.md" },
};
/** By the kind of the source. */
const KIND_SETUP: Record<string, Setup> = {
  s3: { label: "S3", icon: "file", about: "Reads Parquet files from an S3 bucket.", flag: WAREHOUSES, doc: "docs/CLI.md" },
  redshift: { label: "Redshift", icon: "database", about: "Reads a table or a view from Amazon Redshift. It has not been tried with a real cluster yet.", flag: WAREHOUSES, doc: "docs/REDSHIFT.md" },
  snowflake: { label: "Snowflake", icon: "database", about: "Reads a table or a view from Snowflake.", flag: WAREHOUSES, doc: "docs/CHANGE_TARGETS.md" },
  bigquery: { label: "BigQuery", icon: "database", about: "Reads a table or a view from BigQuery.", flag: WAREHOUSES, doc: "docs/CHANGE_TARGETS.md" },
  salesforce: { label: "Salesforce", icon: "database", about: "Reads the records of a Salesforce object.", flag: WAREHOUSES, then: IN_LAKE, doc: "docs/CHANGE_TARGETS.md" },
  google_sheets: { label: "Google Sheets", icon: "sheet", about: "Reads a range of cells from a Google spreadsheet.", flag: WAREHOUSES, then: IN_LAKE, doc: "docs/CHANGE_TARGETS.md" },
  excel_online: { label: "Excel online", icon: "sheet", about: "Reads a range of cells from a workbook in OneDrive or SharePoint.", flag: WAREHOUSES, then: IN_LAKE, doc: "docs/CHANGE_TARGETS.md" },
};
const SQL_SETUP: Setup = { label: "SQL query", icon: "query", about: "Asks a question of the tables in this workbook.",
  how: "SQL is off on this server. The person who runs it turns it on by starting it without:", flag: "--disable-sql", doc: "docs/CLI.md" };

/** Sources whose tables show their first rows at once, and that take a query. */
const DATABASES = new Set(["postgres", "mysql", "redshift", "adbc"]);
const THIS_COMPUTER = /^(localhost|127(\.\d+){3}|::1)$/i;

// ----------------------------------------------------------------- the dialog

/** Open the dialog. Returns what closes it. */
export function getData(o: GetDataOptions): () => void {
  const queue = [...(o.files ?? [])];
  let pane: Pane | null = null;
  /** The chosen file, with its preview and its settings. It stays while another source is looked
   *  at, and goes when the dialog closes or another file is chosen. */
  let held: { pane: Pane; view: HTMLElement; note: string; run: (() => void) | null; label: string } | null = null;
  let run: (() => void) | null = null;
  let busy = false;
  let closed = false;
  let conns: LinkConnection[] = [];
  let space: SpaceListing | null = null;
  /** The server said what it offers: until then nothing is called "needs setup". */
  let asked = false;
  /** The ADBC drivers this server may load, by name; none unless its operator allowed some. */
  let drivers: string[] = [];
  /** How those drivers are addressed: `postgresql`, `flight_sql`. */
  let protocols: string[] = [];
  /** What this space can be read from; asked once. */
  const known = o.space ? loadConnections() : Promise.resolve();

  const body = el("div", { class: "gd-pane", role: "tabpanel", id: "gd-pane", tabindex: "-1" });
  const note = el("span", { class: "gd-note", role: "status" });
  /** Read out when work starts; what comes of it is said by a message or an error. */
  const said = el("span", { class: "sr-only", role: "status" });
  const primary = el("button", { class: "btn btn-primary", type: "button", onclick: () => { if (!busy) run?.(); } }, "Add to workbook");
  const cancel = el("button", { class: "btn", type: "button", onclick: () => stop() }, o.setup ? "Close" : "Cancel");
  const list = el("div", { class: "gd-sources", role: "tablist", "aria-label": "Sources", "aria-orientation": "vertical" });
  const picker = el("input", { type: "file", hidden: true, multiple: true, accept: IMPORT_ACCEPT, onchange: () => {
    take([...(picker.files ?? [])]);
    picker.value = "";
  } });
  const dialog = el("div", { class: "dialog gd", "data-testid": "get-data" },
    el("header", { class: "gd-head" }, el("h2", {}, "Get data"), el("p", {}, o.setup ? "Sources this server can read once they are set up." : "Tables open on a sheet of their own."),
      el("button", { class: "icon-btn", type: "button", "aria-label": "Close", title: "Close (Esc)", onclick: () => shut() }, icon("x"))),
    el("div", { class: "gd-main" }, edges(moreBelow(list)), body),
    el("footer", { class: "gd-foot" }, note, said, cancel, primary), picker);

  const frame: PaneFrame = {
    body,
    note: (text) => { note.textContent = text; },
    primary: (f, label = "Add to workbook") => { run = f; primary.textContent = label; primary.disabled = !f; },
    working: (on, label = "Cancel", words = "Reading…") => {
      busy = on;
      primary.disabled = !run;
      // Not `disabled`: that would drop the focus to the page. It says that it cannot be pressed.
      for (const name of ["aria-busy", "aria-disabled"]) if (on) primary.setAttribute(name, "true"); else primary.removeAttribute(name);
      // The field that Enter was pressed in is turned off while this runs.
      if (on && body.contains(document.activeElement)) (run ? primary : cancel).focus();
      said.textContent = on ? words : "";
      cancel.textContent = on ? label : "Cancel";
      for (const b of list.querySelectorAll("button")) b.disabled = on;
    },
  };

  // --- sources

  let chosen = "file";
  const ready = () => offered(!!o.space, conns.map((c) => c.kind), drivers.length, !!o.sql);
  const sources = () => (o.setup ? [] : ready());
  /** What this server has but does not offer yet, by the id of its tab. */
  const waiting = (): Map<string, Setup> => {
    // Without a space there is nowhere to keep a connection.
    const out = o.space && asked ? needsSetup(ready(), protocols) : new Map<string, Setup>();
    if (!features().sql) out.set("sql", SQL_SETUP);
    return out;
  };

  function drawSources(): void {
    const at = list.contains(document.activeElement);
    const tab = (s: { id: string; label: string; icon: IconName }, off = false) => el("button", { class: `gd-source${off ? " gd-off" : ""}`, type: "button", role: "tab", id: `gd-tab-${s.id}`, "aria-controls": "gd-pane",
      "aria-label": off ? `${s.label}, needs setup` : false, "aria-selected": s.id === chosen ? "true" : "false", tabindex: s.id === chosen ? "0" : "-1", disabled: busy, onclick: () => show(s.id) }, icon(s.icon), el("span", {}, s.label));
    const off = [...waiting()].map(([id, s]) => tab({ id, label: s.label, icon: s.icon }, true));
    list.replaceChildren(...sources().map((s) => tab(s)), ...(off.length ? [el("div", { class: "gd-group", "aria-hidden": "true" }, "Needs setup"), ...off] : []));
    // The sides are looked at again: these are other tabs.
    edges(list);
    body.setAttribute("aria-labelledby", `gd-tab-${chosen}`);
    const on = list.querySelector<HTMLElement>('[aria-selected="true"]');
    if (at) on?.focus();
    // On a narrow window the sources are one line that scrolls: the open one is in view.
    if (on && list.scrollWidth > list.clientWidth) list.scrollLeft = on.offsetLeft - list.offsetLeft - (list.clientWidth - on.offsetWidth) / 2;
  }
  // A line of sources in a narrow window, a column beside the pane otherwise.
  const narrow = matchMedia("(max-width: 720px)");
  const turn = () => list.setAttribute("aria-orientation", narrow.matches ? "horizontal" : "vertical");
  narrow.addEventListener("change", turn);
  turn();
  // Arrows move between sources; Enter or Space shows one, so nothing connects on the way past.
  list.addEventListener("keydown", (e) => {
    const all = [...list.querySelectorAll<HTMLElement>("button")];
    const i = all.indexOf(document.activeElement as HTMLElement), across = list.getAttribute("aria-orientation") === "horizontal";
    const to = e.key === "ArrowDown" || (across && e.key === "ArrowRight") ? i + 1 : e.key === "ArrowUp" || (across && e.key === "ArrowLeft") ? i - 1 : e.key === "Home" ? 0 : e.key === "End" ? all.length - 1 : null;
    if (to === null || i < 0) return;
    e.preventDefault();
    all[(to + all.length) % all.length].focus();
  });

  async function loadConnections(): Promise<void> {
    const [c, s, config] = await Promise.all([o.setup ? savedKinds(o.space!) : sourcesApi.connections(o.workbook).catch(() => []), api.spaces().catch(() => []),
      api.config().catch(() => null) as Promise<ServerSources>]);
    conns = c;
    const allowed = allowedDrivers(config);
    drivers = allowed.map((d) => d.name);
    protocols = allowed.map((d) => d.protocol);
    asked = !!config;
    space = s.find((x) => x.id === o.space) ?? null;
    if (!closed) drawSources();
  }

  function show(id: string): void {
    if (pane !== held?.pane) pane?.leave();
    pane = null;
    chosen = id;
    drawSources();
    body.scrollTop = 0;
    frame.primary(null);
    const setup = waiting().get(id);
    primary.hidden = !!setup;
    if (setup) setupPane(setup);
    else if (id === "file" && held) showHeld();
    else if (id === "file") choosePane();
    else if (id === "paste") pastePane();
    else if (id === "sql") sqlPane();
    else pane = sourcePane(id);
  }

  const heading = (title: string, about: string) => el("div", { class: "gd-title" }, el("h3", {}, title), el("p", {}, about));

  // --- file and paste

  function take(files: File[]): void {
    if (!files.length || busy || o.setup) return;
    queue.splice(0, queue.length, ...files);
    next();
  }

  /** Leave the file that is held, if one is. */
  function dropHeld(): void {
    const h = held;
    held = null;
    if (!h) return;
    h.pane.leave();
    if (pane === h.pane) pane = null;
  }

  /** Show the file that was chosen before, as it was left. */
  function showHeld(): void {
    pane = held!.pane;
    body.replaceChildren(held!.view);
    frame.note(held!.note);
    frame.primary(held!.run, held!.label);
  }

  /** Show the next waiting file, or close when there is none. */
  function next(): void {
    const file = queue.shift();
    if (!file) { shut(); return; }
    dropHeld();
    pane?.leave();
    chosen = "file";
    primary.hidden = false;
    drawSources();
    body.scrollTop = 0;
    // The file draws in a box of its own, so that it can go on reading while another source shows.
    const view = el("div", { class: "gd-held" });
    const mine: Omit<NonNullable<typeof held>, "pane"> = { view, note: "", run: null, label: "" };
    const now = () => (held?.view === view ? held : mine);
    const shown = () => view.isConnected;
    body.replaceChildren(view);
    const own = filePane(o.workbook, file, {
      body: view,
      note: (text) => { now().note = text; if (shown()) frame.note(text); },
      primary: (f, label = "Add to workbook") => { now().run = f; now().label = label; if (shown()) frame.primary(f, label); },
      working: frame.working,
    }, (imported) => {
      held = pane = null;
      void o.added({ from: file.name, imported });
      next();
    }, () => { dropHeld(); show("file"); });
    pane = own;
    held = { ...mine, pane: own };
  }

  function choosePane(): void {
    const pick = el("button", { class: "btn btn-primary", type: "button", onclick: () => picker.click() }, "Choose a file");
    body.replaceChildren(heading("File", "The file is copied into the workbook and never changed."),
      el("div", { class: "gd-drop" }, icon("upload", 20), el("p", {}, "Drop a file here"), pick,
        el("p", { class: "gd-hint" }, `${FILES}. Any number of rows.`)));
    frame.note("You see the first rows before anything is added.");
    pick.focus();
  }

  function pastePane(): void {
    const text = el("textarea", { rows: 12, spellcheck: false, placeholder: "id\tname\tamount\n1\tContoso\t120.50", oninput: () => frame.primary(text.value.trim() ? go : null, "Preview") });
    const go = () => {
      // The same path as a file, so the types and the preview work the same way.
      const kind = text.value.includes("\t") ? "tsv" : "csv";
      take([new File([text.value.endsWith("\n") ? text.value : `${text.value}\n`], `pasted.${kind}`)]);
    };
    body.replaceChildren(heading("Paste", "Cells copied from a spreadsheet, or lines of CSV."),
      el("label", { class: "field gd-paste" }, el("span", {}, "Rows, with the column names first"), text));
    frame.note("For a few cells, paste straight into the sheet instead.");
    frame.primary(null, "Preview");
    text.focus();
  }

  function sqlPane(): void {
    body.replaceChildren(heading("SQL query", "Ask a question of the tables in this workbook."),
      el("p", { class: "gd-text" }, "Write a query, look at its result, then save the result as a new Table."));
    frame.note("Opens at the bottom of the workbook.");
    frame.primary(() => { shut(); o.sql?.(); }, "Open SQL");
    primary.focus();
  }

  /** A source that is not turned on: what it does and what turns it on. */
  function setupPane(s: Setup): void {
    const code = s.flag ? el("code", { class: "connect-code" }, s.flag) : null;
    body.replaceChildren(heading(s.label, s.about),
      code ? el("div", { class: "gd-setup" }, el("p", { class: "gd-text" }, s.how ?? START), el("div", { class: "connect-key" }, code, copyButton(() => s.flag!, code))) : "",
      s.then ? el("p", { class: "gd-text" }, s.then) : "",
      el("p", { class: "gd-text" }, "Read more in ", el("a", { class: "gd-doc", href: `${REPOSITORY}/${s.doc}`, target: "_blank", rel: "noopener noreferrer" }, s.doc), ", in the Alephgrid repository."));
    frame.note("Needs setup. Nothing is connected yet.");
  }

  // --- databases

  function sourcePane(kind: string): Pane {
    const label = KIND_LABEL[kind] ?? kind;
    const form = FORMS[kind];
    const ranges = SHEETS.has(kind);
    const files = kind === "s3";
    const what = ranges ? "Sheet" : files ? "File or folder" : kind === "salesforce" ? "Object" : "Table or view";
    const noun = ranges ? "sheet" : files ? "file" : kind === "salesforce" ? "object" : "table";
    let left = false;
    let seq = 0;
    /** Connections made here that nothing was read from yet: they go when the pane does. */
    const made = new Set<string>();
    const drop = (id: string) => {
      made.delete(id);
      conns = conns.filter((c) => c.id !== id);
      if (space) lakeApi.revoke(space.id, id).catch(() => {});
    };
    const saved = el("div", {});
    const settings = el("div", {});
    const found = el("div", { class: "gd-found" });
    const error = el("div", { class: "dialog-error", role: "alert" });
    body.replaceChildren(heading(label, form?.about ?? "Reads from a saved connection."), saved, settings, found, error);
    frame.note("Loading…");
    void known.then(() => { if (!left) start(); });

    const mine = () => conns.filter((c) => c.kind === kind);

    function start(): void {
      const first = mine()[0];
      drawSaved(first?.id ?? "");
      if (first) void browse(first); else edit();
    }

    function drawSaved(id: string): void {
      const all = mine();
      if (!all.length) { saved.replaceChildren(); return; }
      const select = selectBox({ "aria-label": "Connection", onchange: () => {
        const c = conns.find((x) => x.id === select.value);
        if (c) void browse(c); else edit();
      } }, ...all.map((c) => el("option", { value: c.id }, c.name)), form && canAdd() ? el("option", { value: "" }, "New connection…") : null);
      select.value = id;
      saved.replaceChildren(el("div", { class: "field gd-name" }, el("span", {}, "Connection"), select));
    }

    const canAdd = () => space?.role === "owner";

    /** The form for a new connection. */
    function edit(): void {
      seq++;
      found.replaceChildren();
      error.textContent = "";
      frame.primary(null);
      if (!form || !canAdd()) {
        settings.replaceChildren(el("p", { class: "gd-text" }, `No ${label} connection yet.${features().teams ? " An owner of this space can add one." : ""}`));
        frame.note("");
        return;
      }
      const inputs = new Map<string, { spec: FieldSpec; wrap: HTMLElement; field: HTMLElement & { value: string } }>();
      const sync = () => {
        const auth = inputs.get("auth")?.field.value;
        for (const { spec, wrap } of inputs.values()) wrap.hidden = !!spec.auth && spec.auth !== auth;
      };
      let touched = false;
      for (const spec of form.fields) {
        const id = `gd-${spec.name.replace(":", "-")}`;
        const options = spec.name === "driver" ? drivers.map((d): [string, string] => [d, d]) : spec.options;
        const field: HTMLElement & { value: string } = options
          ? selectBox({ id, "aria-label": spec.label, onchange: () => { if (spec.name === "sslmode") touched = true; sync(); } }, ...options.map(([v, t]) => el("option", { value: v }, t)))
          : spec.lines
            ? el("textarea", { id, rows: spec.lines, class: spec.secret ? "gd-secret" : "", placeholder: spec.placeholder, spellcheck: false, autocomplete: "off" })
            : el("input", { id, type: spec.secret ? "password" : "text", placeholder: spec.placeholder, spellcheck: false,
              autocomplete: spec.secret ? "new-password" : "off", inputmode: spec.name === "port" ? "numeric" : false });
        if (spec.value) field.value = spec.value;
        field.addEventListener("input", () => markInvalid(field, false));
        inputs.set(spec.name, { spec, field, wrap: el("div", { class: "field", style: `grid-column: span ${spec.span}` }, el("label", { for: id }, spec.label), field) });
      }
      // A database on this computer rarely has a certificate; the choice shows and can be changed.
      inputs.get("host")?.field.addEventListener("input", () => {
        if (!touched) inputs.get("sslmode")!.field.value = THIS_COMPUTER.test(inputs.get("host")!.field.value.trim()) ? "disable" : "verify-full";
      });
      sync();

      const connect = el("button", { class: "btn btn-primary btn-small", type: "submit" }, "Connect");
      const hint = el("span", { class: "muted", role: "status" }, files ? "Use an access key that can only read." : "Use a database user that can only read.");
      const submit = async (e: Event) => {
        e.preventDefault();
        if (busy) return;
        error.textContent = "";
        const shown = [...inputs.values()].filter((x) => !x.wrap.hidden);
        const missing = shown.find((x) => !x.spec.optional && !x.field.value.trim());
        if (missing) {
          error.textContent = `Fill in “${missing.spec.label}”.`;
          markInvalid(missing.field, error);
          return;
        }
        const config: Record<string, unknown> = { kind }, secret: Record<string, string> = {}, plain: Record<string, string> = {};
        if (kind === "bigquery") config.auth = "service_account";
        if (files) config.auth = "static";
        for (const { spec, field } of shown) {
          // A password may begin or end with a space.
          const value = spec.secret && !spec.lines ? field.value : field.value.trim();
          if (!value) continue;
          if (spec.name.startsWith("secret:")) secret[spec.name.slice(7)] = value;
          else { plain[spec.name] = value; config[spec.name] = spec.name === "port" ? Number(value) : value; }
        }
        if (config.port !== undefined && !(Number.isInteger(config.port) && (config.port as number) > 0 && (config.port as number) < 65536)) {
          error.textContent = "The port is a number from 1 to 65535.";
          markInvalid(inputs.get("port")!.field, error);
          return;
        }
        frame.working(true, undefined, "Connecting…");
        connect.disabled = true;
        hint.textContent = "Connecting…";
        const typed = { config, ...(Object.keys(secret).length ? { secret } : {}) };
        try {
          // Tried first: a connection that does not work is never kept.
          const entries = (await lakeApi.testNew(space!.id, typed)).listing;
          if (left) return;
          const c = await lakeApi.create(space!.id, { name: form.name(plain).slice(0, 100), ...typed });
          const id = c.id;
          made.add(id);
          if (left) { drop(id); return; }
          // It works: what was typed as a secret does not stay in the page.
          for (const { spec, field } of inputs.values()) if (spec.secret) field.value = "";
          const conn: LinkConnection = { id, name: c.name, kind, can_write: false, guarantee: "" };
          conns = [...conns, conn];
          frame.working(false);
          settings.replaceChildren();
          drawSaved(id);
          tables(conn, entries);
        } catch (err) {
          if (left) return;
          frame.working(false);
          connect.disabled = false;
          hint.textContent = "";
          error.textContent = plainSourceError(err);
        }
      };
      settings.replaceChildren(el("form", { class: "gd-form", onsubmit: submit, autocomplete: "off" },
        el("div", { class: "gd-grid" }, ...[...inputs.values()].map((x) => x.wrap)), el("div", { class: "gd-line gd-connect" }, connect, hint)));
      frame.note(files ? "Your secret key is stored encrypted by Alephgrid." : "Your password is stored encrypted by Alephgrid.");
      inputs.get(form.fields[0].name)!.field.focus();
    }

    /** List what a saved connection can read. */
    async function browse(c: LinkConnection): Promise<void> {
      const at = ++seq;
      settings.replaceChildren();
      error.textContent = "";
      frame.primary(null);
      found.replaceChildren(el("p", { class: "muted" }, `Connecting to ${c.name}…`));
      frame.note("");
      try {
        const entries = await sourcesApi.browse(o.workbook, c.id);
        if (!left && at === seq) tables(c, entries);
      } catch (e) {
        if (left || at !== seq) return;
        found.replaceChildren(el("div", {}, el("button", { class: "btn btn-small", type: "button", onclick: () => void browse(c) }, "Try again")));
        error.textContent = plainSourceError(e);
      }
    }

    /** What to read, and whether it stays connected. */
    function tables(c: LinkConnection, entries: SourceEntry[]): void {
      seq++;
      if (!entries.length) {
        found.replaceChildren(el("p", { class: "gd-text" }, files ? "Connected, but there are no Parquet files in this folder." : "Connected, but this sign-in cannot read any table. Ask the database's owner for read access."));
        frame.note("");
        return;
      }
      const full = (e: SourceEntry) => (files ? e.table : `${e.schema}${ranges ? " · " : "."}${e.table}`);
      const name = el("input", { spellcheck: false, autocomplete: "off" });
      const range = el("input", { placeholder: "A1:F", spellcheck: false, autocomplete: "off" });
      const key = el("input", { spellcheck: false, autocomplete: "off", placeholder: "id" });
      const updated = el("input", { spellcheck: false, autocomplete: "off", placeholder: "updated_at" });
      let entry: SourceEntry | null = null;
      let named = false;
      name.addEventListener("input", () => { named = !!name.value; });
      const details = el("div", { class: "gd-details", hidden: true });
      const choose = (e: SourceEntry) => {
        entry = e;
        if (!named) name.value = files ? e.table.replace(/\/?\*\.parquet$|\.parquet$/, "").split("/").pop() || e.schema : e.table;
        details.hidden = false;
        frame.primary(() => void add(c));
        foot();
        clearRows();
        // A database gives a few rows at once; files are read through first, so on request.
        if (DATABASES.has(kind)) void showRows();
      };
      const rows = entries.map((e) => {
        const radio = el("input", { type: "radio", name: "gd-table", class: "sr-only", onchange: () => choose(e) });
        const facts = [e.kind === "table" || e.kind === "file" || ranges ? "" : e.kind.replace("_", " "), e.estimated_rows > 0 ? `about ${formatCount(e.estimated_rows)} row${e.estimated_rows === 1 ? "" : "s"}` : e.estimated_rows === 0 ? "empty or very small" : ""].filter(Boolean).join(" · ");
        return { text: full(e).toLowerCase(), node: el("label", { class: "gd-row" }, radio, icon(ranges ? "sheet" : "table"), el("span", {}, full(e)), el("span", { class: "muted" }, facts)), radio };
      });
      const none = el("p", { class: "gd-row muted", hidden: true }, "No match.");
      const box = el("div", { class: "gd-rows", role: "radiogroup", "aria-label": what }, ...rows.map((r) => r.node), none);
      const search = rows.length > 8 ? el("input", { type: "search", placeholder: "Find a table", "aria-label": "Find a table", spellcheck: false, oninput: () => {
        const q = search!.value.trim().toLowerCase();
        for (const r of rows) r.node.hidden = !r.text.includes(q);
        none.hidden = rows.some((r) => !r.node.hidden);
      } }) : null;

      // Instead of a table: the result of a query over a schema's tables.
      let asking = false;
      const schemas = [...new Set(entries.map((e) => e.schema))];
      const schema = selectBox({ "aria-label": "Schema", onchange: () => clearRows() }, ...schemas.map((s) => el("option", { value: s }, s)));
      schema.value = schemas.includes("public") ? "public" : schemas[0];
      const query = el("textarea", { id: "gd-query", rows: 6, class: "gd-sql", spellcheck: false, autocomplete: "off", placeholder: "SELECT region, sum(amount) AS total\nFROM orders\nGROUP BY region",
        oninput: () => { markInvalid(query, false); clearRows(); foot(); } });
      /** What is chosen, as the server takes it; null while something is missing. */
      const chosenRead = (): ({ connection: string; schema: string } & ({ table: string } | { query: string })) | null => {
        if (asking) return query.value.trim() ? { connection: c.id, schema: schema.value, query: query.value.trim() } : null;
        const table = ranges ? range.value.trim() : entry?.table;
        return entry && table ? { connection: c.id, schema: entry.schema, table } : null;
      };

      // --- the first rows

      let rowsSeq = 0;
      const rowsBox = el("div", { class: "gd-preview", tabindex: "0", role: "region", "aria-label": "First rows", hidden: true });
      const rowsNote = el("span", { class: "muted", role: "status" });
      const peek = el("button", { class: "btn btn-small", type: "button", onclick: () => void showRows() }, "Show the first rows");
      function clearRows(): void {
        rowsSeq++;
        rowsBox.hidden = true;
        rowsNote.textContent = "";
        peek.disabled = false;
      }
      async function showRows(): Promise<void> {
        const read = chosenRead();
        error.textContent = "";
        if (!read) {
          error.textContent = asking ? "Write a query first." : "Fill in the cell range, for example A1:F.";
          markInvalid(asking ? query : range, error);
          return;
        }
        const at = ++rowsSeq;
        peek.disabled = true;
        rowsNote.textContent = asking || files ? "Reading. A large one can take a few minutes." : "Reading the first rows…";
        try {
          const p = await sourcesApi.preview(o.workbook, read);
          if (left || at !== rowsSeq) return;
          rowsNote.textContent = p.note ?? "";
          rowsBox.replaceChildren(previewTable(p));
          rowsBox.hidden = false;
        } catch (err) {
          if (left || at !== rowsSeq) return;
          rowsNote.textContent = "";
          error.textContent = plainSourceError(err);
          if (asking) markInvalid(query, error);
        }
        peek.disabled = false;
      }

      let live = true;
      const about = el("span", { class: "muted" });
      const foot = () => {
        about.textContent = live ? "You refresh it when you want. To edit it, make a copy." : "A one-time copy you can edit. It is not refreshed.";
        frame.primary(chosenRead() || (ranges && entry && !asking) ? () => void add(c) : null);
        frame.note(asking && !query.value.trim() ? "Write a query over the tables of one schema." : !asking && !entry ? `Choose a ${noun}.` : live ? `Opens ${asking ? "the result" : full(entry!)} as a new table, connected and read-only. Refreshes only when you ask.` : "Opens as a table on a new sheet that you can edit.");
      };
      const mode = (text: string, on: boolean) => el("label", {}, el("input", { type: "radio", name: "gd-mode", class: "sr-only", checked: on, onchange: () => { live = on; foot(); } }), el("span", {}, text));

      async function add(conn: LinkConnection): Promise<void> {
        if (busy) return;
        error.textContent = "";
        const read = chosenRead();
        const from = asking ? `a query over ${schema.value}` : full(entry!);
        if (!read) { error.textContent = "Fill in the cell range, for example A1:F."; markInvalid(range, error); return; }
        const keep = live;
        frame.working(true, "Continue in background");
        frame.note(`Reading ${from}. A large table can take a few minutes.`);
        try {
          const out = await sourcesApi.link(o.workbook, { ...read, name: name.value.trim() || undefined,
            updated_column: kind === "postgres" && !asking ? updated.value.trim() || undefined : undefined,
            key: key.value.split(",").map((k) => k.trim()).filter(Boolean) });
          made.delete(conn.id);
          let connected = true;
          if (!keep) {
            // A copy is a table read once and then let go of.
            try { await sourcesApi.unlink(o.workbook, out.link.id); connected = false; }
            catch (err) { toast(`${out.table.name} was added but is still connected: ${(err as Error).message}`, "error"); }
          }
          frame.working(false);
          void o.added({ from: `${label} · ${from}`, table: out.table.name, rows: out.table.row_count, live: connected });
          shut();
        } catch (err) {
          frame.working(false);
          if (left) { toast(`${from[0].toUpperCase()}${from.slice(1)} was not added. ${plainSourceError(err)}`, "error"); if (made.has(conn.id)) drop(conn.id); return; }
          error.textContent = plainSourceError(err);
          foot();
        }
      }

      const more = el("details", { class: "gd-more", hidden: files }, el("summary", {}, "More options"),
        el("div", { class: "gd-grid" }, kind === "postgres"
          ? el("label", { class: "field", style: "grid-column: span 6" }, el("span", {}, "Last-changed column (optional)"), updated, el("small", {}, "A refresh then reads only the rows that changed."))
          : el("label", { class: "field", style: "grid-column: span 6" }, el("span", {}, "Key column (optional)"), key, el("small", {}, "A column that is different in every row. A refresh matches rows by it."))));
      details.replaceChildren(
        el("div", { class: "gd-line" }, peek, rowsNote), rowsBox,
        el("div", { class: "gd-line" }, el("div", { class: "gd-seg", role: "radiogroup", "aria-label": "Keep it connected" }, mode("Live, read-only", true), mode("Copy into the workbook", false)), about),
        el("div", { class: "gd-grid" },
          el("label", { class: "field", style: "grid-column: span 6" }, el("span", {}, "Table name"), name),
          ranges ? el("label", { class: "field", style: "grid-column: span 6" }, el("span", {}, "Cell range, column names first"), range) : null),
        more);
      const tableWay = el("div", { class: "gd-way" }, el("div", { class: "gd-what" }, el("span", { class: "gd-label" }, what), search), box);
      const queryWay = el("div", { class: "gd-way", hidden: true },
        el("div", { class: "field gd-name", hidden: schemas.length < 2 }, el("span", {}, "Schema"), schema),
        el("div", { class: "field" }, el("label", { for: "gd-query" }, "Query"), query,
          el("small", {}, "Write one SELECT using the table names without the schema, for example orders. Alephgrid copies those tables in full and runs the query here, not on your database.")));
      const way = (text: string, on: boolean) => el("label", {}, el("input", { type: "radio", name: "gd-way", class: "sr-only", checked: !on, onchange: () => {
        asking = on;
        tableWay.hidden = on;
        queryWay.hidden = !on;
        more.hidden = on;
        details.hidden = !on && !entry;
        if (!named) name.value = on ? "query" : entry?.table ?? "";
        error.textContent = "";
        clearRows();
        foot();
        if (on) query.focus();
      } }), el("span", {}, text));
      const ways = DATABASES.has(kind) && features().sql
        ? el("div", { class: "gd-line" }, el("div", { class: "gd-seg", role: "radiogroup", "aria-label": "What to read" }, way("A table", false), way("A query", true))) : null;
      found.replaceChildren(el("p", { class: "gd-ok", role: "status" }, icon("check"),
        `Connected · ${formatCount(entries.length)} ${noun}${entries.length === 1 ? "" : "s"} you can read`),
        ...(ways ? [ways] : []), tableWay, queryWay, details);
      foot();
      (search ?? rows[0].radio).focus();
    }

    return {
      leave: () => {
        left = true;
        // While a read runs, its connection is needed until it ends.
        if (!busy) for (const id of made) drop(id);
      },
    };
  }

  // --- closing

  /** The Cancel button: stops the pane's own work first, when it has some. */
  function stop(): void {
    if (busy && pane?.cancel?.()) return;
    shut();
  }

  function shut(): void {
    if (closed) return;
    closed = true;
    dropHeld();
    pane?.leave();
    modal.close();
    o.closed?.();
  }

  const modal = openModal(dialog, shut);
  const backdrop = dialog.parentElement!;
  // A file dropped anywhere while the dialog is open is taken, not opened by the browser.
  backdrop.addEventListener("dragover", (e) => { e.preventDefault(); if (!busy) dialog.classList.add("gd-dropping"); });
  backdrop.addEventListener("dragleave", (e) => { if (!backdrop.contains(e.relatedTarget as Node | null)) dialog.classList.remove("gd-dropping"); });
  backdrop.addEventListener("drop", (e) => {
    e.preventDefault();
    dialog.classList.remove("gd-dropping");
    take([...(e.dataTransfer?.files ?? [])]);
  });
  if (queue.length) next();
  else if (o.setup) void known.then(() => { const first = waiting().keys().next().value; if (!closed && first) { show(first); list.querySelector<HTMLElement>('[aria-selected="true"]')?.focus(); } });
  else show(o.source && sources().some((s) => s.id === o.source) ? o.source : "file");
  return shut;
}

/** The saved connections of a space, as the dialog reads them; none when they cannot be listed. */
export const savedKinds = (space: string): Promise<LinkConnection[]> => lakeApi.list(space)
  .then((all) => all.map((c) => ({ id: c.id, name: c.name, kind: c.config.kind, can_write: false, guarantee: "" })), () => []);

/** The first rows of a source, with each column's type at the source. */
/** A column's type in plain words. */
function typeName(sql: string): string {
  const places = /^DECIMAL\(\d+,\s*(\d+)\)/i.exec(sql)?.[1];
  if (places) return places === "0" ? "Whole number" : `Decimal, ${places} place${places === "1" ? "" : "s"}`;
  return /INT/i.test(sql) ? "Whole number" : /DOUBLE|FLOAT|REAL/i.test(sql) ? "Number" : /BOOL/i.test(sql) ? "True/false" : /TIMESTAMP/i.test(sql) ? "Date and time" : /^DATE/i.test(sql) ? "Date" : /^TIME/i.test(sql) ? "Time" : "Text";
}

function previewTable(p: SourcePreview): HTMLElement {
  const numeric = p.columns.map((c) => /INT|DOUBLE|FLOAT|DECIMAL|DATE|TIME/.test(c.sql_type));
  return el("table", { class: "result-table" },
    el("caption", {}, p.rows.length ? `First ${formatCount(p.rows.length)} row${p.rows.length === 1 ? "" : "s"}` : p.note ? "Columns" : "No rows, only columns."),
    el("thead", {}, el("tr", {}, ...p.columns.map((c, i) => el("th", { scope: "col", class: numeric[i] ? "num" : "" }, el("div", { class: "gd-col" }, c.name), el("span", { class: "muted", title: c.source_type }, typeName(c.sql_type)))))),
    el("tbody", {}, ...p.rows.map((r) => el("tr", {}, ...r.map((v, i) => el("td", { class: numeric[i] ? "num" : "" }, v ?? ""))))));
}

/** The dialog for one file, without other sources (the home page's new workbook). Resolves with
 *  what was imported, or null when it was cancelled. */
export function importFile(workbook: string, file: File): Promise<Imported | null> {
  return new Promise((resolve) => {
    let got: Imported | null = null;
    getData({ workbook, files: [file], added: (a) => { if ("imported" in a) got = a.imported; }, closed: () => resolve(got) });
  });
}
