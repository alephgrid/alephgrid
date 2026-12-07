// Linked tables (docs/GOVERNED_SCALE_PLAN.md track E, docs/CHANGE_TARGETS.md): a table or view
// of a Postgres, Snowflake or BigQuery connection, a Salesforce object, or a cell range of a
// Google Sheets or Excel online sheet, read by the server into a workbook table. Editors link
// and refresh them and set a refresh schedule; space owners turn write-back on, after which an
// approved change to the table is written to its source first, each row only if it is still
// as the review saw it, with the guarantee that kind of source allows (stated before it is
// turned on and on every review page). The connection's credentials stay on the server;
// nothing here ever sees them.

import { withStepUp } from "./agents";
import { http, seg } from "./api";
import { formatCount } from "./format";
import type { LinkedTable, RefreshOutcome, SourceEntry } from "./protocol";
import { confirmDialog, el, formDialog, panelDialog, refusal, toast, toastError } from "./ui";

type LinkConnection = { id: string; name: string; kind: string; can_write: boolean; guarantee: string };
type Receipt = { seq: number; hash: string; kid: string };

export const sourcesApi = {
  list: (wb: string) => http<LinkedTable[]>("GET", `/api/workbooks/${seg(wb)}/sources`),
  connections: (wb: string) => http<LinkConnection[]>("GET", `/api/workbooks/${seg(wb)}/sources/connections`),
  browse: (wb: string, connection: string) => http<SourceEntry[]>("GET", `/api/workbooks/${seg(wb)}/sources/browse?connection=${encodeURIComponent(connection)}`),
  link: (wb: string, b: { connection: string; schema: string; table: string; name?: string; updated_column?: string; key?: string[] }) =>
    http<{ table: { name: string; row_count: number }; link: LinkedTable["link"]; receipt?: Receipt }>("POST", `/api/workbooks/${seg(wb)}/sources`, b),
  refresh: (wb: string, link: string, full = false) =>
    http<{ outcome: RefreshOutcome; snapshot: string; rows_read: number; source_rows: number; receipt?: Receipt }>("POST", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/refresh`, { full }),
  /** `isolation` (Postgres): how the rows a change only read are guarded at the source (`read_committed`: locked FOR SHARE; `serializable`). */
  writeback: (wb: string, link: string, enabled: boolean, isolation?: "read_committed" | "serializable") =>
    http<{ source: string; guarantee?: string; receipt?: Receipt }>("PUT", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/writeback`, { enabled, isolation }),
  schedule: (wb: string, link: string, every_minutes: number | null) => http<unknown>("PUT", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/schedule`, { every_minutes }),
  unlink: (wb: string, link: string) => http<void>("DELETE", `/api/workbooks/${seg(wb)}/sources/${seg(link)}`),
  /** Dismiss the flag that rows changed at the source outside the ledger. */
  dismissDrift: (wb: string, link: string) => http<void>("DELETE", `/api/workbooks/${seg(wb)}/sources/${seg(link)}/drift`),
};

const KIND_LABEL: Record<string, string> = {
  postgres: "Postgres", snowflake: "Snowflake", bigquery: "BigQuery", salesforce: "Salesforce", google_sheets: "Google Sheets", excel_online: "Excel online",
};

/** Kinds whose linked tables are cell ranges with a header row. */
const SHEETS = new Set(["google_sheets", "excel_online"]);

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
  if (t.control.drift) return `${read} · changed at the source outside the ledger`;
  if (t.control.reconcile) return `${read} · catching up with the source`;
  if (t.control.last_error) return `${read} · last refresh failed`;
  return read;
}

/** "Link a table…": pick a connection, then a table, object or cell range, then a name (and,
 *  for spreadsheets, the key column). */
export async function linkTableDialog(workbook: string, opened: (table: string) => void): Promise<void> {
  let conns: LinkConnection[];
  try { conns = await sourcesApi.connections(workbook); } catch (e) { toastError(e); return; }
  if (!conns.length) {
    toast("This space has no connection to link from yet. A space owner adds one in Lake connections.", "info", 6000);
    return;
  }
  const pick = conns.length === 1 ? { connection: conns[0].id } : await formDialog("Link a table", [
    { name: "connection", label: "Connection", type: "select", options: conns.map((c) => ({ value: c.id, label: `${c.name} · ${KIND_LABEL[c.kind] ?? c.kind}` })) },
  ], "Next");
  if (!pick) return;
  const conn = conns.find((c) => c.id === pick.connection);
  const kind = conn?.kind ?? "postgres";
  let entries: SourceEntry[];
  try { entries = await sourcesApi.browse(workbook, pick.connection); } catch (e) { toastError(e); return; }
  if (!entries.length) { toast("The connection's read credential reaches no table.", "info"); return; }
  const sheets = SHEETS.has(kind);
  const label = (e: SourceEntry) => sheets
    ? `${e.schema} · ${e.table}${e.estimated_rows >= 0 ? ` · about ${formatCount(e.estimated_rows)} rows` : ""}`
    : `${e.schema}.${e.table} · ${e.kind.replace("_", " ")}${e.key.length ? ` · key ${e.key.join(", ")}` : " · no key"}${e.estimated_rows >= 0 ? ` · about ${formatCount(e.estimated_rows)} rows` : ""}`;
  const fields = [
    { name: "source", label: sheets ? "Sheet" : kind === "salesforce" ? "Object" : "Table or view", type: "select" as const, options: entries.map((e, i) => ({ value: String(i), label: label(e) })) },
    ...(sheets ? [{ name: "range", label: "Cell range", placeholder: "e.g. A1:F", hint: "The first row holds the column names. Leave the end row off (A1:F) so new rows are read too." }] : []),
    { name: "name", label: "Name in this workbook (optional)", placeholder: "the source's name" },
    ...(kind === "postgres" ? [{ name: "updated_column", label: "Updated-at column (optional)", placeholder: "e.g. updated_at",
      hint: "A column the source sets when a row changes. Refreshes then read only changed rows. Without one, a table is read by transaction (Postgres 13 and later) or whole." }] : []),
    ...(kind === "postgres" ? [] : [{ name: "key", label: sheets ? "Key column" : "Key columns (optional)", placeholder: sheets ? "e.g. id" : kind === "salesforce" ? "Id, or an external id field" : "the declared key",
      hint: sheets ? "A column whose values are filled and distinct in every row. Needed to write changes back." : kind === "salesforce" ? "New records can be written back only with an external id key." : "Comma-separated. The warehouse does not enforce keys; the values must be distinct." }]),
  ];
  const v = await formDialog(`Link a ${KIND_LABEL[kind] ?? ""} ${sheets ? "range" : kind === "salesforce" ? "object" : "table"}`.replace("  ", " "), fields, "Link", (vals) => refusal(async () => {
    const e = entries[Number(vals.source)];
    const table = sheets ? (vals.range?.trim() || e.table) : e.table;
    const key = (vals.key ?? "").split(",").map((k) => k.trim()).filter(Boolean);
    const out = await sourcesApi.link(workbook, { connection: pick.connection, schema: e.schema, table, name: vals.name.trim() || undefined, updated_column: vals.updated_column?.trim() || undefined, key });
    toast(`Linked ${e.schema}${sheets ? " " : "."}${table} as ${out.table.name}: ${formatCount(out.table.row_count)} rows${out.receipt ? `, receipt #${out.receipt.seq}` : ""}`, "success");
    opened(out.table.name);
  }));
  void v;
}

/** One linked table in the dialog: source, freshness, schedule, write-back and actions. */
function linkRow(workbook: string, t: LinkedTable, editor: boolean, owner: boolean, redraw: () => Promise<void>, near: HTMLElement): HTMLElement {
  const sheets = SHEETS.has(t.link.kind);
  const source = `${t.connection_name ?? "a revoked connection"}: ${t.link.schema}${sheets ? " " : "."}${t.link.source_table}`;
  const key = t.link.columns.filter((c) => c.key).map((c) => c.source);
  const facts = [
    `${KIND_LABEL[t.link.kind] ?? t.link.kind}`,
    `${formatCount(t.link.source_rows)} rows at the source`,
    `read ${ago(t.link.refreshed_at)} (${t.link.refresh_mode})`,
    t.control.refresh_minutes ? `refreshed every ${t.control.refresh_minutes} min` : "refreshed on request",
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
      await sourcesApi.schedule(workbook, t.link.id, n);
      toast(n ? `${t.link.table} is refreshed every ${n} min` : `${t.link.table} is refreshed on request only`, "success");
    }));
  }
  if (owner && !t.link.view && key.length) {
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
    actions.push(act("Unlink", async () => {
      if (!(await confirmDialog(`Unlink ${t.link.table}?`, "The table stays as it is; it is no longer refreshed or written back.", "Unlink"))) return;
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
  if (!d) return null;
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

/** "Linked tables…": every linked table of the workbook. `editor`: may refresh, schedule and
 *  unlink; `owner`: may turn write-back on and off. */
export function linkedTablesDialog(workbook: string, editor: boolean, owner: boolean, opened: (table: string) => void): void {
  panelDialog("Linked tables", async (body) => {
    const draw = async () => {
      const all = await sourcesApi.list(workbook);
      const list = all.length ? el("ul", { class: "check-list" }, ...all.map((t) => linkRow(workbook, t, editor, owner, draw, body)))
        : el("p", { class: "muted" }, "No linked tables yet.");
      const add = el("div", { class: "dialog-actions" }, el("button", { class: "btn", type: "button", onclick: () => void linkTableDialog(workbook, (n) => { opened(n); void draw(); }) }, "Link a table…"));
      body.replaceChildren(...(editor ? [list, add] : [list]));
    };
    await draw();
  }, { lede: "Tables read from a database, a warehouse, Salesforce or a spreadsheet. A refresh merges the source's rows by key; with write-back on, approved changes go to the source first, with the guarantee each source allows." });
}
