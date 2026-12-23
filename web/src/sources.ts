// Linked tables (docs/GOVERNED_SCALE_PLAN.md track E, docs/CHANGE_TARGETS.md): a table or view
// of a Postgres, Snowflake or BigQuery connection, a Salesforce object, or a cell range of a
// Google Sheets or Excel online sheet, read by the server into a workbook table. Editors link
// and refresh them and set a refresh schedule; space owners turn write-back on, after which an
// approved change to the table is written to its source first, each row only if it is still
// as the review saw it, with the guarantee that kind of source allows (stated before it is
// turned on and on every review page). The connection's credentials stay on the server;
// nothing here ever sees them.

import { features } from "./features";
import { withStepUp } from "./agents";
import { http, seg } from "./api";
import { formatCount } from "./format";
import type { LinkedTable, RefreshOutcome, SourceEntry, SourcePreview } from "./protocol";
import { confirmDialog, el, formDialog, panelDialog, toast, toastError } from "./ui";

export type LinkConnection = { id: string; name: string; kind: string; can_write: boolean; guarantee: string };
/** When a Table is refreshed: every so many minutes, or daily at `HH:MM` in a time zone; neither: on request. */
export type Schedule = { every_minutes?: number; daily_at?: string; time_zone?: string };
export type SendOutcome = { status: "sent" | "conflict" | "waiting" | "sign" | "unknown"; changeset: string; reason?: string };

/** A schedule in words: "Every 15 minutes", "Hourly", "Daily at 09:00". */
export function scheduleText(c: LinkedTable["control"]): string {
  if (c.daily_at) return `Daily at ${c.daily_at}${c.time_zone && c.time_zone !== Intl.DateTimeFormat().resolvedOptions().timeZone ? ` (${c.time_zone.replace(/_/g, " ")})` : ""}`;
  const m = c.refresh_minutes;
  if (!m) return "Only when you ask";
  return m === 60 ? "Hourly" : m % 1440 === 0 ? m === 1440 ? "Every 24 hours" : `Every ${m / 1440} days` : m % 60 === 0 ? `Every ${m / 60} hours` : `Every ${formatCount(m)} minutes`;
}

type Receipt = { seq: number; hash: string; kid: string };

export const sourcesApi = {
  list: (wb: string) => http<LinkedTable[]>("GET", `/api/workbooks/${seg(wb)}/sources`),
  connections: (wb: string) => http<LinkConnection[]>("GET", `/api/workbooks/${seg(wb)}/sources/connections`),
  browse: (wb: string, connection: string) => http<SourceEntry[]>("GET", `/api/workbooks/${seg(wb)}/sources/browse?connection=${encodeURIComponent(connection)}`),
  /** The first rows and the columns of a table, files or a query, before anything is added. */
  preview: (wb: string, b: { connection: string; schema: string } & ({ table: string } | { query: string })) =>
    http<SourcePreview>("POST", `/api/workbooks/${seg(wb)}/sources/preview`, b),
  link: (wb: string, b: { connection: string; schema: string; table?: string; query?: string; name?: string; updated_column?: string; key?: string[] }) =>
    http<{ table: { name: string; row_count: number }; link: LinkedTable["link"]; receipt?: Receipt }>("POST", `/api/workbooks/${seg(wb)}/sources`, b),
  refresh: (wb: string, link: string, full = false) =>
    http<{ outcome: RefreshOutcome; snapshot: string; rows_read: number; source_rows: number; receipt?: Receipt }>("POST", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/refresh`, { full }),
  /** `isolation` (Postgres): how the rows a change only read are guarded at the source (`read_committed`: locked FOR SHARE; `serializable`). */
  writeback: (wb: string, link: string, enabled: boolean, isolation?: "read_committed" | "serializable") =>
    http<{ source: string; guarantee?: string; receipt?: Receipt }>("PUT", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/writeback`, { enabled, isolation }),
  schedule: (wb: string, link: string, s: Schedule) => http<LinkedTable["control"]>("PUT", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/schedule`, s),
  /** Stop the refresh that runs now. */
  cancel: (wb: string, link: string) => http<{ cancelled: boolean }>("POST", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/cancel`),
  /** What write-back still needs: a key, a write credential or the marker table. */
  writebackNeeds: (wb: string, link: string) =>
    http<{ source: string; guarantee: string; space: string; connection: string; kind: string; needs: "key" | "credential" | "marker" | null; why: string | null; ddl: string | null }>("GET", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/writeback`),
  writeCredential: (space: string, connection: string, user: string, password: string) => http<unknown>("PUT", `/api/spaces/${seg(space)}/lake/${seg(connection)}/write-credential`, { user, password }),
  marker: (wb: string, link: string) => http<{ created: boolean }>("POST", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/marker`),
  /** Send everything that waits to the source: all of it, or nothing. */
  /** `digest`: of the changes the person looked at. The server answers 409 when others wait by now. */
  send: (wb: string, link: string, digest: string) => http<SendOutcome>("POST", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/send`, { digest }),
  unlink: (wb: string, link: string) => http<void>("DELETE", `/api/workbooks/${seg(wb)}/sources/${seg(link)}`),
  /** Dismiss the flag that rows changed at the source outside the ledger. */
  dismissDrift: (wb: string, link: string) => http<void>("DELETE", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/drift`),
};

/** What a Table was read from, at its source. */
export const placeOf = (l: LinkedTable["link"]): string =>
  l.query ? `a query over ${l.schema}` : `${l.schema}${SHEETS.has(l.kind) ? " " : l.kind === "s3" ? "/" : "."}${l.source_table}`;

export const KIND_LABEL: Record<string, string> = {
  postgres: "Postgres", mysql: "MySQL", redshift: "Redshift", snowflake: "Snowflake", bigquery: "BigQuery", salesforce: "Salesforce", google_sheets: "Google Sheets", excel_online: "Excel online", s3: "S3", adbc: "ADBC",
};

/** Kinds whose linked tables are cell ranges with a header row. */
export const SHEETS = new Set(["google_sheets", "excel_online"]);

/** Kinds that are only read: the server takes no write credential for them. */
export const READ_ONLY_KINDS = new Set(["s3", "adbc", "mysql", "redshift"]);

/** Rows changed at the source outside the ledger, in a sentence: "3 rows changed, 1 went". */
export function driftText(t: LinkedTable): string | null {
  const d = t.control.drift;
  if (!d) return null;
  const parts: string[] = [];
  if (d.updated) parts.push(`${formatCount(d.updated)} row${d.updated === 1 ? "" : "s"} changed`);
  if (d.inserted) parts.push(`${formatCount(d.inserted)} added`);
  if (d.deleted) parts.push(`${formatCount(d.deleted)} deleted`);
  return parts.join(", ");
}

const driftTotal = (o: RefreshOutcome) => (o.drift ? o.drift.updated + o.drift.inserted + o.drift.deleted : 0);

/** After a refresh: how many rows changed at the source outside the ledger, if any. */
function driftedText(o: RefreshOutcome): string {
  if (!features().governance) return "";
  const n = driftTotal(o);
  return n ? `; ${formatCount(n)} row${n === 1 ? "" : "s"} changed at the source outside the ledger` : "";
}

/** "3 min ago", "2 h ago", or the day. */
export function ago(ms: number): string {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return new Date(ms).toLocaleDateString();
}

/** Freshness in a few words: "read 3 min ago" (with a warning when the last refresh failed). */
export function freshness(t: LinkedTable): string {
  const read = `read ${ago(t.link.refreshed_at)}`;
  if (t.control.drift && features().governance) return `${read} · changed at the source outside the ledger`;
  if (t.control.reconcile) return `${read} · catching up with the source`;
  if (t.control.last_error) return `${read} · last refresh failed`;
  return read;
}

/** Why a source could not be read, in words for the person who typed its address. */
export function plainSourceError(e: unknown, source = "The database"): string {
  const text = e instanceof Error ? e.message : String(e);
  const missing = /has no table or view (\S+) this connection may read/i.exec(text) ?? /(\S+) has no columns this connection may read/i.exec(text) ?? /relation "([^"]+)" does not exist/i.exec(text);
  if (missing) return `${source} has no table ${missing[1]}, or this user may not read it.`;
  if (/private, loopback or link-local/i.test(text)) return "This server does not connect to this address: it is on a private network, or on the server itself. To allow it, start the server with --allow-private-lake-endpoints.";
  if (/without TLS/i.test(text)) return "Without encryption, your password and data could be read on the way. Turn encryption on.";
  if (/does not resolve/i.test(text)) return "No server was found at this host. Check the spelling, or your network.";
  if (/connection refused/i.test(text)) return "The host answered, but no database listens on this port. Check the host and the port.";
  if (/took longer than|did not answer in time/i.test(text)) return "The database did not answer in time. Check the host and the port, and that a firewall lets this server in.";
  const denied = /Access denied for user .* to database '([^']+)'/i.exec(text) ?? /Unknown database '([^']+)'/i.exec(text);
  if (denied) return `There is no database ${denied[1]}, or this user may not read it.`;
  if (/does not offer encryption/i.test(text)) return "This database does not offer encryption. Turn it on at the database, or connect without encryption if the database is on your own network.";
  if (/certificate was not accepted/i.test(text)) return "The database's certificate was not accepted. If it uses a certificate of its own, the connection needs that certificate. The host must be the name in it.";
  if (/authentication failed|Access denied for user/i.test(text)) return "The database did not accept this user and password.";
  return text;
}

/** Ask before letting go of a source. The caller unlinks. */
export function disconnectDialog(t: LinkedTable, lost = ""): Promise<boolean> {
  return confirmDialog(`Disconnect ${t.link.table}?`, `${lost ? `${lost} ` : ""}The rows stay in this workbook and you can edit them. They are no longer refreshed from ${KIND_LABEL[t.link.kind] ?? "the source"}, which is not changed. Disconnecting cannot be undone, but you can add the table again with Get data.`, "Disconnect");
}

/** One linked table in the dialog: source, freshness, schedule, write-back and actions. */
function linkRow(workbook: string, t: LinkedTable, editor: boolean, owner: boolean, redraw: () => Promise<void>, near: HTMLElement): HTMLElement {
  const source = `${t.connection_name ?? "a revoked connection"}: ${placeOf(t.link)}`;
  const key = t.link.columns.filter((c) => c.key).map((c) => c.source);
  const facts = [
    `${KIND_LABEL[t.link.kind] ?? t.link.kind}`,
    `${formatCount(t.link.source_rows)} rows at the source`,
    `read ${ago(t.link.refreshed_at)} (${t.link.refresh_mode})`,
    t.control.paused ? "schedule paused" : t.control.refresh_minutes || t.control.daily_at ? `refreshes: ${scheduleText(t.control).toLowerCase()}` : "refreshed on request",
    key.length ? `key ${key.join(", ")}` : "no key: read whole",
    ...(t.control.writeback ? [t.control.isolation === "serializable" ? "rows read: serializable" : "rows read: locked FOR SHARE"] : []),
  ];
  const act = (label: string, f: () => Promise<void>, title?: string) => el("button", { class: "btn btn-small", type: "button", title, onclick: async () => {
    try { await f(); await redraw(); } catch (e) { toastError(e, near); }
  } }, label);
  const actions: HTMLElement[] = [];
  if (editor) {
    actions.push(act("Refresh", async () => {
      const r = await sourcesApi.refresh(workbook, t.link.id);
      const o = r.outcome;
      toast(`${o.table}: ${o.mode} read, +${o.inserted} ~${o.updated} −${o.deleted}${driftedText(o)}`, o.drift && driftTotal(o) ? "info" : "success");
    }, "Read the source again; only changed rows when it can"));
    if (t.link.kind === "postgres") {
      actions.push(act("Read whole", async () => {
        const r = await sourcesApi.refresh(workbook, t.link.id, true);
        const o = r.outcome;
        toast(`${o.table}: read whole, +${o.inserted} ~${o.updated} −${o.deleted}${driftedText(o)}`, o.drift && driftTotal(o) ? "info" : "success");
      }));
    }
    actions.push(act("Schedule…", async () => {
      const v = await formDialog(`Refresh ${t.link.table}`, [
        { name: "every", label: "Every (minutes)", type: "number", value: t.control.refresh_minutes ? String(t.control.refresh_minutes) : "", hint: "5 to 10,080; empty: on request only." },
      ], "Save");
      if (!v) return;
      const n = v.every.trim() ? Number(v.every) : null;
      await sourcesApi.schedule(workbook, t.link.id, n ? { every_minutes: n } : {});
      toast(n ? `${t.link.table} is refreshed every ${n} min` : `${t.link.table} is refreshed on request only`, "success");
    }));
  }
  if (features().governance && owner && !t.link.view && key.length && !READ_ONLY_KINDS.has(t.link.kind)) {
    actions.push(t.control.writeback
      ? act("Stop write-back", async () => {
        if (!(await confirmDialog(`Stop writing ${t.link.table} back?`, `Approved changes to ${t.link.table} will change only this workbook's copy, and the next refresh replaces them.`, "Stop write-back"))) return;
        await withStepUp(() => sourcesApi.writeback(workbook, t.link.id, false));
        toast("Write-back is off", "success");
      })
      : act("Turn on write-back…", async () => {
        if (!t.can_write) { toast("The connection has no write credential. Add one in Lake connections first.", "info", 6000); return; }
        let isolation: "read_committed" | "serializable" | undefined;
        if (t.link.kind === "postgres") {
          // Postgres: the rows a change was computed from are checked again in its transaction.
          const v = await formDialog(`Write approved changes to ${source}?`, [
            { name: "isolation", label: "Rows a change only read", type: "select", value: "read_committed", options: [
              { value: "read_committed", label: "Lock them and compare with this copy (FOR SHARE)" },
              { value: "serializable", label: "Serializable: the source also catches rows that appeared" },
            ], hint: `From now on, approving a change to ${t.link.table} writes it to ${source} first, in one transaction, each row only if it is still as the review saw it. The rows the change was computed from are checked again there too. Guarantee: ${t.guarantee}. The source needs the marker table alephgrid.applied (see Operations, Write-back).` },
          ], "Turn on write-back");
          if (!v) return;
          isolation = v.isolation === "serializable" ? "serializable" : "read_committed";
        } else if (!(await confirmDialog(`Write approved changes to ${source}?`,
          `From now on, approving a change to ${t.link.table} writes it to ${source} first, each row only if it is still as the review saw it. Guarantee: ${t.guarantee}. The review page and the sign-off say so.`, "Turn on write-back"))) return;
        const r = await withStepUp(() => sourcesApi.writeback(workbook, t.link.id, true, isolation));
        toast(`Write-back to ${r.source} is on${r.receipt ? `; receipt #${r.receipt.seq}` : ""}`, "success");
      }));
  }
  if (editor) {
    actions.push(act("Disconnect…", async () => {
      if (!(await disconnectDialog(t))) return;
      await sourcesApi.unlink(workbook, t.link.id);
    }));
  }
  return el("li", { class: "control-row" },
    el("div", { class: "control-main" },
      el("strong", { class: "mono" }, t.link.table),
      el("span", { class: "muted" }, ` from ${source}`),
      t.control.writeback ? el("span", { class: "check-mark check-pass", title: `Approved changes are written to the source. Guarantee: ${t.guarantee}` }, " ✓ writes back") : null),
    el("p", { class: "muted check-detail" }, facts.join(" · ")),
    t.control.writeback ? el("p", { class: "muted check-detail" }, `Guarantee: ${t.guarantee}.`) : null,
    t.control.last_error ? el("p", { class: "check-detail rv-margin-note" }, `The last refresh failed: ${t.control.last_error}`) : null,
    t.control.reconcile ? el("p", { class: "check-detail rv-margin-note" }, "A change reached the source but not this workbook; the next refresh brings it in.") : null,
    driftNote(workbook, t, editor, redraw, near),
    actions.length ? el("div", { class: "agent-actions" }, ...actions) : null);
}

/** Rows that changed at the source without a write-back of the ledger (drift): which rows,
 *  when it was found, and who and when are unknown. Editors dismiss it once they looked. */
function driftNote(workbook: string, t: LinkedTable, editor: boolean, redraw: () => Promise<void>, near: HTMLElement): HTMLElement | null {
  const d = t.control.drift;
  if (!d || !features().governance) return null;
  const keys = d.keys.slice(0, 12).map((k) => `${k.key} (${k.kind})`).join(", ");
  const more = d.updated + d.inserted + d.deleted > 12 ? ", …" : "";
  return el("div", { class: "check-detail rv-margin-note", role: "note" },
    el("p", {}, el("strong", {}, "Changed at the source outside the ledger: "), `${driftText(t)}. Found by the ${d.mode} read ${ago(d.at)}${d.by === "schedule" ? " (scheduled)" : ""}. Who changed them and when is not known; no receipt covers them.`),
    keys ? el("p", { class: "mono muted" }, `${keys}${more}`) : null,
    d.mode === "incremental" ? el("p", { class: "muted" }, "Reads of changed rows cannot see deleted rows; Read whole checks those too.") : null,
    editor ? el("div", { class: "agent-actions" }, el("button", { class: "btn btn-small", type: "button", onclick: async () => {
      try { await sourcesApi.dismissDrift(workbook, t.link.id); toast("Dismissed; the audit log keeps the finding", "success"); await redraw(); } catch (e) { toastError(e, near); }
    } }, "Dismiss")) : null);
}

/** "Connected Tables…": every linked table of the workbook. `editor`: may refresh, schedule and
 *  unlink; `owner`: may turn write-back on and off. */
export function linkedTablesDialog(workbook: string, editor: boolean, owner: boolean, add: () => void): void {
  panelDialog("Connected Tables", async (body, close) => {
    const draw = async () => {
      const all = await sourcesApi.list(workbook);
      const list = all.length ? el("ul", { class: "check-list" }, ...all.map((t) => linkRow(workbook, t, editor, owner, draw, body)))
        : el("p", { class: "muted" }, "No connected Tables yet.");
      const actions = el("div", { class: "dialog-actions" }, el("button", { class: "btn", type: "button", onclick: () => { close(); add(); } }, "Get data…"));
      body.replaceChildren(...(editor ? [list, actions] : [list]));
    };
    await draw();
  }, { lede: features().governance
    ? "Tables read from a database, a warehouse, Salesforce or a spreadsheet. A refresh merges the source's rows by key; with write-back on, approved changes go to the source first, with the guarantee each source allows."
    : "Tables read from a database. A refresh brings in what changed there; nothing is written back." });
}
