// Sending what people changed in a connected Table back to its source: the review of what
// waits, conflicts first, and the steps that turn write-back on. Nothing here writes by
// itself: a person presses Send, and the server writes all of it in one transaction or nothing.

import { withStepUp } from "../agents";
import { HttpError, type Rpc } from "../api";
import { changesetApi } from "../changesets";
import { formatCount } from "../format";
import type { DraftAt, DraftCell, LinkedTable, SourceDrafts, SourceValue } from "../protocol";
import { KIND_LABEL, placeOf, plainSourceError, sourcesApi } from "../sources";
import { icon } from "../icons";
import { choiceDialog, confirmDialog, dialogParts, el, formDialog, moreBelow, openModal, toast, toastError } from "../ui";

/** Rows of each list shown at once. */
const SHOWN = 200;
const some = (n: number, one: string, many = `${one}s`) => `${formatCount(n)} ${n === 1 ? one : many}`;

/** "3 changes": rows changed, added and deleted. */
export const changeCount = (d: SourceDrafts): string => some(d.rows, "change");
/** "3 changes not sent". */
export const unsentText = (d: SourceDrafts): string => `${changeCount(d)} not sent`;

/** What the marks in the grid mean, for the ones that show; "" when nothing waits. */
export function draftKey(all: SourceDrafts[]): string {
  const bar = all.some((d) => d.cells.some((c) => !c.conflict) || d.inserts.some((x) => !x.conflict && d.cells.some((c) => c.record === x.record && !!c.after)));
  return [bar ? "Amber bar: not sent." : "", !bar && all.some((d) => d.inserts.length) ? "Plus sign: empty new row." : "", all.some((d) => d.deletes.length) ? "Struck through: will be deleted." : "", all.some((d) => d.conflicts) ? "Red !: in conflict." : ""].filter(Boolean).join(" ");
}

/** "2 changed cells, 1 new row and 1 deleted row". */
export function changesText(d: SourceDrafts): string {
  const cells = d.cells.filter((c) => c.record >= 0).length;
  const parts = [cells ? some(cells, "changed cell") : "", d.inserts.length ? some(d.inserts.length, "new row") : "", d.deletes.length ? some(d.deletes.length, "deleted row") : ""].filter(Boolean);
  return parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}` : parts[0] ?? "Nothing";
}

const and = (parts: string[]) => (parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}` : parts[0] ?? "");
/** "id 8" for the key "id=8". */
const named = (key: string) => key.replace(/^\(|\)$/g, "").replace(/(^|, )([^=,]+)=/g, "$1$2 ");

/** What becomes of each kind of change when none of them is sent: "Your 2 cell edits go back to
 *  what Postgres has. Row id 8 is no longer marked for deletion." */
export function dropText(d: SourceDrafts, source: string): string {
  const cells = d.cells.filter((c) => c.record >= 0).length, n = d.deletes.length;
  return [cells ? `Your ${some(cells, "cell edit")} ${cells === 1 ? "goes" : "go"} back to the last value read from ${source}.` : "",
    d.inserts.length ? `Your ${some(d.inserts.length, "new row")} ${d.inserts.length === 1 ? "is" : "are"} removed from this table.` : "",
    n ? `${n > 3 ? `${formatCount(n)} rows` : `Row${n === 1 ? "" : "s"} ${and(d.deletes.map((x) => named(x.key)))}`} ${n === 1 ? "is" : "are"} no longer marked for deletion.` : ""].filter(Boolean).join(" ");
}

const shown = (v: string | undefined) => (v === undefined || v === "" ? el("span", { class: "send-empty" }, "empty") : el("span", {}, v));

/** Review and send: what waits, with both values where the source has moved, and one button
 *  that sends all of it. `done` runs when the Table shows something else than before. */
export async function reviewDrafts(workbook: string, t: LinkedTable, rpc: Rpc, done: () => Promise<void>): Promise<void> {
  const table = t.link.table, source = KIND_LABEL[t.link.kind] ?? t.link.kind;
  let d: SourceDrafts;
  try { d = await rpc.call("source_drafts", { table }); } catch (e) { toastError(e); return; }
  if (!d.rows) { toast(`Nothing waits to be sent to ${source}`); return; }
  const body = moreBelow(el("div", { class: "send-body", tabindex: "0", role: "region", "aria-label": "What will be sent" }));
  const lede = el("p", { class: "dialog-lede" }), status = el("p", { class: "send-status", role: "alert" });
  const effect = el("p", { class: "send-effect" });
  const send = el("button", { class: "btn btn-primary", type: "button", onclick: () => void go() });
  const cancel = el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Close");
  const shut = () => { if (!cancel.disabled) modal.close(); };
  const box = el("div", { class: "dialog wide sheet-dialog send-dialog" }, ...dialogParts("Review and send", [lede, body, effect, status], [cancel, send], shut));

  const resolve = async (items: DraftAt[], keep_mine: boolean) => {
    try {
      d = await rpc.call("source_drafts_resolve", { table, items, keep_mine });
      status.textContent = "";
      draw();
      void done();
      if (!d.rows) { modal.close(); toast("No changes are left to send"); return; }
      (body.querySelector<HTMLElement>("button") ?? send).focus();
    } catch (e) { status.textContent = (e as Error).message; }
  };
  const choose = (items: DraftAt[], what: string, mine = "Keep mine", theirs = `Keep ${source} value`) => el("span", { class: "send-choice" },
    el("button", { class: "btn btn-small", type: "button", "aria-label": `${mine}: ${what}`, onclick: () => void resolve(items, true) }, mine),
    el("button", { class: "btn btn-small", type: "button", "aria-label": `${theirs}: ${what}`, onclick: () => void resolve(items, false) }, theirs));
  /** One part of the review. Each item is one or more lines of the same grid: row, column, values. */
  const list = (title: string, count: number, head: string[], items: HTMLElement[][], o: { cls?: string; note?: string } = {}) => (count ? el("section", { class: `send-part ${o.cls ?? ""}` },
    el("h3", {}, o.cls === "send-conflicts" ? icon("warning", 14) : null, title, el("span", { class: "send-count" }, formatCount(count))), o.note ? el("p", { class: "send-note" }, o.note) : null,
    el("table", {}, el("thead", {}, el("tr", {}, ...head.map((h) => el("th", { scope: "col" }, h)))), el("tbody", {}, ...items.slice(0, SHOWN).flat())),
    items.length > SHOWN ? el("p", { class: "send-more" }, `and ${formatCount(items.length - SHOWN)} more`) : null) : null);
  const row = (...cells: (string | HTMLElement)[]) => el("tr", {}, ...cells.map((c) => el("td", {}, c)));
  const change = (c: DraftCell) => el("span", { class: "send-change" }, shown(c.before), el("span", { class: "send-arrow", "aria-label": "becomes" }, "→"), shown(c.after));
  const keys = new Set(t.link.columns.filter((c) => c.key).map((c) => c.name)), order = t.link.columns.map((c) => c.name);
  /** All of a row that goes: "Customer 8 · Pune · 58.00". */
  const whole = (values: SourceValue[]) => values.filter((v) => !keys.has(v.column)).map((v) => v.value ?? "empty").join(" · ");

  // Whose change it is, when someone else typed it: sending it is the sender's decision.
  const byline = (...by: (string | undefined)[]) => {
    const who = [...new Set(by.filter((x): x is string => !!x))];
    return who.length ? el("span", { class: "send-by" }, `typed by ${who.join(", ")}`) : null;
  };
  const signed = (what: string | HTMLElement, ...by: (string | undefined)[]) => { const line = byline(...by); return line ? el("span", {}, what, line) : what; };

  const draw = () => {
    const updates = d.cells.filter((c) => c.record >= 0), stuck = updates.filter((c) => c.conflict);
    const typed = (record: number) => d.cells.filter((c) => c.record === record).sort((a, b) => order.indexOf(a.column) - order.indexOf(b.column));
    const wide = (tr: HTMLElement) => { tr.lastElementChild!.setAttribute("colspan", "2"); return tr; };
    const conflict = (key: string, column: string, yours: string | HTMLElement, now: string | HTMLElement, choice: HTMLElement) => {
      const tr = row(key, column, yours, now, choice);
      tr.children[2].setAttribute("data-label", "Your value"); tr.children[3].setAttribute("data-label", `In ${source} now`);
      return [tr];
    };
    const rowsStuck = [...d.deletes.filter((x) => x.conflict).map((x) => ({ ...x, key: named(x.key), what: "Delete this row" })), ...d.inserts.filter((x) => x.conflict).map((x) => ({ ...x, key: "New row", what: "Add this row" }))];
    const fresh = d.inserts.filter((x) => !x.conflict), gone = d.deletes.filter((x) => !x.conflict), many = stuck.length + rowsStuck.length;
    lede.textContent = `${changesText(d)} for ${source}, ${placeOf(t.link)}. All of them are sent, or none.`;
    body.replaceChildren(...[
      list("Needs your decision", many, ["Row", "Column", "Your value", `In ${source} now`, ""], [
        ...stuck.map((c) => conflict(named(c.key), c.column, signed(shown(c.after), c.by), c.theirs === undefined && /gone|deleted/i.test(c.conflict ?? "") ? el("span", { class: "send-empty" }, "row is gone") : shown(c.theirs), choose([{ record: c.record, column: c.column }], `${c.column} of ${named(c.key)}`))),
        ...rowsStuck.map((x) => conflict(x.key, "", signed(x.what, x.by), x.conflict ?? "", choose([{ record: x.record }], x.key))),
      ], { cls: "send-conflicts", note: `Someone changed ${many === 1 ? "this value" : "these values"} in ${source} after you did. Pick one${many === 1 ? "" : " for each"}, then send.` }),
      list("Deleted rows", gone.length, ["Row", "Values"], gone.map((x) => [wide(row(named(x.key), signed(whole(x.values) || "All of its values", x.by)))]), { cls: "send-deletes" }),
      list("Updates", updates.length - stuck.length, ["Row", "Column", "Change"], updates.filter((c) => !c.conflict).map((c) => [row(named(c.key), c.column, signed(change(c), c.by))])),
      list("New rows", fresh.length, ["Row", "Column", "Value"], fresh.map((x) => {
        const has = typed(x.record).filter((c) => c.after !== undefined && c.after !== ""), left = order.filter((n) => !has.some((c) => c.column === n)), by = byline(x.by, ...has.map((c) => c.by));
        const lines = [...has.map((c) => row("", c.column, c.after ?? "")), ...(left.length ? [row("", "Left empty", el("span", { class: "send-empty" }, left.join(", ")))] : [])];
        lines[0]?.firstElementChild!.append("New", ...(by ? [by] : []));
        return lines;
      })),
    ].filter((x): x is HTMLElement => !!x));
    body.querySelector(".send-deletes th:last-child")?.setAttribute("colspan", "2");
    effect.replaceChildren(`This changes ${source} now. Undo in Alephgrid does not reverse it.`, ...(d.deletes.length ? [" ", el("strong", {}, `${some(d.deletes.length, "row")} will be deleted.`)] : []));
    send.textContent = d.conflicts ? `Choose ${some(d.conflicts, "value")} first` : `Send ${changeCount(d)} to ${source}`;
    send.disabled = d.conflicts > 0;
  };

  const go = async () => {
    send.disabled = cancel.disabled = true;
    send.textContent = "Sending…";
    status.textContent = "";
    const count = d.rows;
    try {
      const r = await withStepUp(() => sourcesApi.send(workbook, t.link.id, d.digest));
      let status_ = r.status, reason = r.reason;
      if (r.status === "sign") {
        // Someone with a passkey signs what is sent.
        const cs = await changesetApi.decideSigned(workbook, r.changeset, true);
        status_ = cs.state === "applied" ? "sent" : cs.state === "pending" ? "waiting" : "conflict";
        reason = (cs as { reason?: string }).reason;
        if (status_ === "conflict") await sourcesApi.refresh(workbook, t.link.id, true).catch(() => undefined);
      }
      if (status_ === "sent") {
        modal.close();
        toast(`${some(count, "change")} sent to ${source}`, "success");
        await done();
        return;
      }
      if (status_ === "waiting") {
        modal.close();
        toast(reason ?? "Another person has to approve this. It waits in Review.", "info", 8000);
        await done();
        return;
      }
      if (status_ === "unknown") status.textContent = reason ?? `It is not known yet whether ${source} took the changes. Alephgrid checks again in a minute; do not send them again until then.`;
      // Lost with the connection, this says nothing about what was sent.
      d = await rpc.call("source_drafts", { table }).catch(() => d);
      draw();
      if (status_ === "conflict") status.textContent = d.conflicts ? `Nothing was sent. ${some(d.conflicts, "row")} ${d.conflicts === 1 ? "needs" : "need"} your decision.` : `Nothing was sent. ${source} changed since you typed. ${reason ?? ""}`;
      void done();
    } catch (e) {
      // Something else waits by now, perhaps: show what does, and let the person look again.
      if (e instanceof HttpError && e.status === 409) {
        d = await rpc.call("source_drafts", { table }).catch(() => d);
        void done();
        if (!d.rows) { modal.close(); toast(`Nothing waits to be sent to ${source}`); return; }
      }
      draw();
      status.textContent = /changed since you opened/.test((e as Error).message) ? "Nothing was sent: something changed since you opened this. Look again, then send." : `Nothing was sent. ${plainSourceError(e)}`;
    } finally { cancel.disabled = false; }
  };
  draw();
  const modal = openModal(box, shut);
}

const REFUSED = /authentication failed|did not accept/i;

/** Ask for the database user that writes, and try it. `said`: why it is asked again. */
async function signIn(workbook: string, space: string, t: LinkedTable, said = ""): Promise<boolean> {
  const source = KIND_LABEL[t.link.kind] ?? t.link.kind;
  return !!(await formDialog(`Sign in to write to ${source}`, [
    { name: "user", label: "Database user" },
    { name: "password", label: "Password", type: "password" },
  ], "Continue", async (f) => {
    if (!f.user.trim()) return "Give the name of the database user.";
    try {
      await withStepUp(() => sourcesApi.writeCredential(space, t.link.connection, f.user.trim(), f.password));
      await sourcesApi.writebackNeeds(workbook, t.link.id);
      return null;
    } catch (e) { return plainSourceError(e, source); }
  }, { parts: [said ? el("p", {}, said) : null,
    el("p", {}, `Enter a second database user, used only for sending. It needs SELECT, INSERT, UPDATE and DELETE on ${placeOf(t.link)}. The password is stored encrypted.`)] }));
}

/** Turn write-back on, asking first for what is missing. False when the person stopped. */
export async function turnOnWriteBack(workbook: string, space: string, t: LinkedTable): Promise<boolean> {
  const source = KIND_LABEL[t.link.kind] ?? t.link.kind;
  try {
    for (;;) {
      let n: Awaited<ReturnType<typeof sourcesApi.writebackNeeds>>;
      try { n = await sourcesApi.writebackNeeds(workbook, t.link.id); } catch (e) {
        // The user kept for writing is not let in any more: ask again instead of ending here.
        if (!REFUSED.test((e as Error).message)) throw e;
        if (!(await signIn(workbook, space, t, `${source} no longer accepts the user kept for writing. Sign in again.`))) return false;
        continue;
      }
      if (n.needs === "key") {
        await choiceDialog("Write-back needs a primary key", n.why ?? "", [{ value: "ok", label: "OK", primary: true }]);
        return false;
      }
      if (n.needs === "credential") {
        if (!(await signIn(workbook, space, t))) return false;
        continue;
      }
      if (n.needs === "marker") {
        if (!(await markerDialog(source, n.ddl ?? "", () => withStepUp(() => sourcesApi.marker(workbook, t.link.id))))) return false;
        continue;
      }
      const tried = t.link.kind === "postgres" ? "" : ` This has been tried by hand with Postgres only, not yet with ${source}.`;
      const yes = await choiceDialog(`Turn on write-back for ${t.link.table}?`,
        `What you change in the table waits here, marked, until you send it. ${source} changes only when you press Review and send, then Send. Agents cannot send, and cannot change this table.${tried}`,
        [{ value: "yes", label: "Turn on write-back", primary: true }]);
      if (yes !== "yes") return false;
      await withStepUp(() => sourcesApi.writeback(workbook, t.link.id, true));
      toast(`Write-back is on. Changes to ${t.link.table} wait until you send them.`, "success", 6000);
      return true;
    }
  } catch (e) { toast(plainSourceError(e), "error", 8000); return false; }
}

export async function turnOffWriteBack(workbook: string, t: LinkedTable): Promise<boolean> {
  if (!(await confirmDialog("Turn off write-back?", `${t.link.table} will be read-only again. The source is not changed.`, "Turn off"))) return false;
  try {
    await withStepUp(() => sourcesApi.writeback(workbook, t.link.id, false));
    toast("Write-back is off", "success");
    return true;
  } catch (e) { toastError(e); return false; }
}

/** The table that keeps a send from being written twice: its statements, and a button that runs them. */
function markerDialog(source: string, ddl: string, make: () => Promise<unknown>): Promise<boolean> {
  return new Promise((resolve) => {
    const end = (v: boolean) => { modal.close(); resolve(v); };
    const error = el("p", { class: "dialog-error", role: "alert" });
    const text = ddl.replace(/;\s*/g, ";\n").trim();
    const copy = el("button", { class: "btn btn-small", type: "button", onclick: async () => {
      try { await navigator.clipboard.writeText(text); copy.textContent = "Copied"; setTimeout(() => { copy.textContent = "Copy"; }, 1500); } catch { toast("Your browser did not allow copying. Select the text instead.", "error"); }
    } }, "Copy");
    const run = el("button", { class: "btn btn-primary", type: "button", onclick: async () => {
      run.disabled = true;
      try { await make(); end(true); } catch (e) { error.textContent = plainSourceError(e); run.disabled = false; }
    } }, "Create it for me");
    const box = el("div", { class: "dialog wide sheet-dialog" }, ...dialogParts("One small table is needed first", [
      el("p", { "data-describes": true }, `Alephgrid notes each send in the table alephgrid.applied, so that nothing is ever written twice. Create it in ${source} with these statements, or let Alephgrid run them with the user that writes.`),
      el("div", { class: "send-ddl-box" }, el("pre", { class: "send-ddl", tabindex: "0", "aria-label": "SQL statements" }, text), copy), error,
    ], [el("button", { class: "btn", type: "button", onclick: () => end(false) }, "Cancel"),
      el("button", { class: "btn", type: "button", onclick: () => end(true) }, "I created it"), run], () => end(false)));
    const modal = openModal(box, () => end(false));
  });
}
