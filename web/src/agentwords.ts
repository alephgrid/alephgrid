// What an agent did, wants to do and may do, in words and in cells. No page here: the agent
// panel, the connect popover, Home and the grid read the same functions.

import { columnLetter, formatCount } from "./format";
import type { AgentStep, AgentWaiting, AgentWriting, EffectPlace, SheetEffect } from "./protocol";

const n = (count: number, one: string, many = `${one}s`): string => `${formatCount(count)} ${count === 1 ? one : many}`;
const capital = (s: string): string => s.charAt(0).toUpperCase() + s.slice(1);

/** The server's sentences with the page's words: rows, not records, and grouped figures. What
 *  stands in “quotes” is a name and stays as it is. */
export function plainWords(text: string): string {
  return text.split(/(“[^”]*”)/).map((part) => part.startsWith("“") ? part
    : part.replace(/\brecord(s?)\b/g, "row$1").replace(/(^|[\s(])(\d{4,})(?=[\s),;.]|$)/g, (_, before: string, digits: string) => before + formatCount(Number(digits)))).join("");
}

// ------------------------------------------------------------------ what agents may do

/** How a workbook starts out on a person's own computer (the server's default). */
export const USUAL_WRITING: AgentWriting = { mode: "direct", limit: 1000 };

/** What agents may do under a workbook's setting, in one or two sentences. */
export function mayDo(w: AgentWriting): string {
  if (w.mode === "wait") return "It can read this workbook. Every change it makes waits for you.";
  return w.limit > 0
    ? "Small changes apply at once and can be undone. Deletions and large overwrites wait for you."
    : "Changes that only add apply at once and can be undone. Deletions and overwriting filled cells wait for you.";
}

/** The same on one line. */
export const mayDoShort = (w: AgentWriting): string => w.mode === "wait" ? "Every change waits for you."
  : w.limit > 0 ? `Edits apply at once, up to ${n(w.limit, "overwritten cell")}. Deletions wait for you.`
  : "Adding applies at once. Overwriting and deleting wait for you.";

/** An agent as people read it: never its raw id. */
export const agentName = (name: string): string => (/^agent:[0-9a-f]{6,}$/i.test(name) ? "The agent" : name);

// ------------------------------------------------------------------ what a step did

const where = (places: EffectPlace[]): string => {
  const at = places.filter((p) => p.range);
  return !at.length ? places[0] ? ` in ${places[0].sheet}` : "" : `${/^[\p{L}\p{N}_.]+$/u.test(at[0].sheet) ? ` in ${at[0].sheet}!${at[0].range}` : ` in ${at[0].range} on “${at[0].sheet}”`}${at.length > 1 ? ` and ${n(at.length - 1, "more place")}` : ""}`;
};

/** The history's own words for a change a person approved, which name a changeset and an id. */
const APPLIED = /apply changeset(?: "([\s\S]+)" proposed by [^\s.]+)?/i;
/** The server names a step a person approved "approved change"; its summary holds the title. */
const approvedTitle = (s: AgentStep): string | undefined => (s.approved ? APPLIED.exec(s.summary)?.[1] : undefined);

/** What to call a step. */
export const stepName = (s: AgentStep): string => {
  const title = approvedTitle(s) ?? s.label;
  if (!/^approved change$/i.test(title.trim())) return title;
  const did = s.effect ? effectWords(s.effect) : "";
  return did || "A change you approved";
};

/** What a step did, or "" when its label is all there is to say. */
export function stepWords(s: AgentStep): string {
  const e = s.effect;
  if (!e) {
    if (APPLIED.test(s.summary)) return "";
    const said = s.summary.startsWith(`${s.agent}: `) ? s.summary.slice(s.agent.length + 2) : s.summary;
    return said.trim() === s.label.trim() ? "" : plainWords(said);
  }
  const words = effectWords(e);
  return words === stepName(s) ? "" : words;
}

/** What an effect did, as a sentence or two without the last full stop. */
function effectWords(e: SheetEffect): string {
  const over = Math.min(e.overwritten, e.cells), empty = e.cells - over;
  const out = [
    e.added.length ? `Added ${e.added.join(", ")}` : "",
    over && !e.added.length ? `Overwrote ${n(over, "cell")}${where(e.places)}` : "",
    empty && !e.added.length ? `Wrote ${n(empty, over ? "empty cell" : "cell")}${over ? "" : where(e.places)}` : "",
    e.rows_added ? `Added ${n(e.rows_added, "row")}` : "",
    e.changed.length ? `Changed ${e.changed.join(", ")}` : "",
    e.deleted.length ? `Deleted ${e.deleted.join(", ")}` : e.rows_deleted ? `Deleted ${n(e.rows_deleted, "row")}` : "",
  ].filter(Boolean);
  return plainWords(out.join(". "));
}

// ------------------------------------------------------------------ a change that waits

export interface Decision {
  /** The fact, from the server's count: "Deletes 3 rows of orders". It is the card's title. */
  title: string;
  /** What else the change does, or "". */
  more: string;
  /** The buttons name the act. */
  yes: string;
  no: string;
  /** What the message says once it is done. */
  done: string;
  kept: string;
  /** It destroys something: rows, columns, or values that are there. */
  danger: boolean;
  /** Of those, the ones that delete. */
  deletes: boolean;
  /** Said on the outline in the grid: "will delete". */
  tag: string;
  /** Whether approving it can be taken back. */
  undo: string;
}

export function decision(w: AgentWaiting): Decision {
  const e = w.sheet_effect;
  const sum = (key: "inserted" | "updated" | "deleted") => w.tables.reduce((t, x) => t + x[key], 0);
  const rows = Math.max(e?.rows_deleted ?? 0, sum("deleted")), added = Math.max(e?.rows_added ?? 0, sum("inserted")), updated = sum("updated");
  const columns = e?.columns_deleted ?? 0, sheets = e?.sheets_deleted ?? 0, charts = sheets ? 0 : e?.charts_deleted ?? 0;
  const cells = e?.cells ?? 0, over = e?.overwritten ?? 0;
  const tables = w.tables.map((t) => t.table).join(", ");
  const at = e ? where(e.places) : "";
  const wholes = columns || sheets || charts;
  const facts = [
    rows && !wholes ? `Deletes ${n(rows, "row")}${tables && ` of ${tables}`}` : e?.deleted.length ? `Deletes ${e.deleted.join(", ")}` : rows ? `Deletes ${n(rows, "row")}${tables && ` of ${tables}`}` : "",
    e?.added.length ? `Adds ${e.added.join(", ")}` : added ? `Adds ${n(added, "row")}${tables && ` to ${tables}`}` : "",
    // The cells that go with a sheet or a column are said with it.
    over && !wholes ? `Overwrites ${n(over, "cell")}${at}` : "",
    cells > over && !wholes && !e?.added.length ? `Fills ${n(cells - over, "empty cell")}${over ? "" : at}` : "",
    !cells && updated ? `Changes ${n(updated, "row")}${tables && ` of ${tables}`}` : "",
    e?.changed.length ? `Changes ${e.changed.join(", ")}` : "",
  ].filter(Boolean).map((s) => plainWords(s).replace(/[“”]/g, ""));
  const title = facts[0] ?? "Changes the workbook", more = facts.slice(1).map((s) => `${s}.`).join(" ");
  const undo = !e ? "Change history shows whether it can be undone." : e.not_undoable ? `This cannot be undone: ${plainWords(e.not_undoable).replace(/[.\s]+$/, "")}.` : "You can undo this from Changes.";

  const act = (verb: string, past: string, what: string, no: string, kept: string, kind: "delete" | "overwrite" | "" = ""): Decision =>
    ({ title, more, undo, yes: `${verb} ${what}`, no, done: `${past} ${what}`, kept, danger: !!kind, deletes: kind === "delete", tag: kind ? `will ${kind}` : "will change" });
  const kinds = [rows && !wholes, columns, sheets, charts].filter(Boolean).length;
  if (kinds > 1) return act("Delete", "Deleted", "all of this", "Keep it", "Kept: nothing was deleted", "delete");
  if (sheets) return act("Delete", "Deleted", sheets === 1 ? "sheet" : n(sheets, "sheet"), sheets === 1 ? "Keep sheet" : "Keep sheets", "Sheet kept", "delete");
  if (columns) return act("Delete", "Deleted", columns === 1 ? "column" : n(columns, "column"), columns === 1 ? "Keep column" : "Keep columns", "Column kept", "delete");
  if (rows) return act("Delete", "Deleted", n(rows, "row"), rows === 1 ? "Keep row" : "Keep rows", rows === 1 ? "Row kept" : "Rows kept", "delete");
  if (charts) return act("Delete", "Deleted", charts === 1 ? "chart" : n(charts, "chart"), "Keep it", "Chart kept", "delete");
  if (over) return act("Overwrite", "Overwrote", n(over, "cell"), "Keep cells", "Cells kept", "overwrite");
  if (cells && !e?.added.length) return act("Write", "Wrote", n(cells, "cell"), "Leave empty", "Left as it was");
  if (added) return act("Add", "Added", n(added, "row"), "Do not add", "Nothing was added");
  if (updated) return act("Change", "Changed", n(updated, "row"), "Keep rows", "Rows kept", "overwrite");
  if (e?.added.length === 1) {
    const what = /^(\w+)/.exec(e.added[0])?.[1] ?? "it";
    return act("Add", "Added", what, "Do not add", "Nothing was added");
  }
  return { ...act("Apply", "Applied", "change", "Keep as it is", "Left as it was"), done: "Applied" };
}

/** What the person decided, as a sentence about them: "You kept the 3 rows". */
export function decided(d: Decision, yes: boolean): string {
  if (yes) return d.done === "Applied" ? "You applied it" : `You ${d.done.charAt(0).toLowerCase()}${d.done.slice(1)}`;
  if (!/^Keep/.test(d.no) || d.yes === "Apply change") return `You said no: ${d.kept.charAt(0).toLowerCase()}${d.kept.slice(1)}`;
  const what = d.yes.replace(/^\S+ /, "");
  return what === "all of this" ? "You kept all of it" : `You kept the ${what}`;
}

/** Why a change waited, as a sentence. */
export function whyWaiting(w: AgentWaiting): string {
  const why = w.reason.trim();
  if (/^(it waits because )?it deletes [^;]*$/i.test(why)) return "Deletions always wait for you.";
  if (/^(it waits because )?in this workbook every change by an agent waits/i.test(why)) return "In this workbook every change waits for you.";
  return capital(plainWords(why)).replace(/([^.!?])$/, "$1.");
}

// ------------------------------------------------------------------ what it is doing

const DOING: Record<string, string> = {
  list_workbooks: "Listed the workbooks", describe_workbook: "Looked over the workbook", preview_table: "Read the first rows of a table",
  read_range: "Read cells", read_sheet: "Read a sheet", run_query: "Ran a query", explain_query: "Checked a query", run_saved_query: "Ran a saved query",
  run_analysis: "Ran an analysis", fetch_result: "Read a result", verify_result: "Checked a result", job_status: "Waited for a long read",
  search_catalog: "Searched tables and columns", changeset_status: "Checked on a waiting change", list_changesets: "Checked on its changes",
  withdraw_changeset: "Took back a waiting change", write_cells: "Wrote cells", format_range: "Formatted cells", add_sheet: "Added a sheet",
  add_column: "Added a column", set_view: "Sorted or filtered a table", create_chart: "Made a chart", update_chart: "Changed a chart",
  create_summary: "Made a summary", delete_rows: "Asked to delete rows", delete_columns: "Asked to delete a column", delete_sheet: "Asked to delete a sheet",
  undo_step: "Undid its own change",
};

const DOING_NOW: Record<string, string> = {
  list_workbooks: "Listing the workbooks", describe_workbook: "Looking over the workbook", preview_table: "Reading the first rows of a table",
  read_range: "Reading cells", read_sheet: "Reading a sheet", run_query: "Running a query", explain_query: "Checking a query", run_saved_query: "Running a saved query",
  run_analysis: "Running an analysis", fetch_result: "Reading a result", verify_result: "Checking a result", job_status: "Waiting for a long read",
  search_catalog: "Searching tables and columns", changeset_status: "Checking on a waiting change", list_changesets: "Checking on its changes",
  withdraw_changeset: "Taking back a waiting change", write_cells: "Writing cells", format_range: "Formatting cells", add_sheet: "Adding a sheet",
  add_column: "Adding a column", set_view: "Sorting or filtering a table", create_chart: "Making a chart", update_chart: "Changing a chart",
  create_summary: "Making a summary", delete_rows: "Asking to delete rows", delete_columns: "Asking to delete a column", delete_sheet: "Asking to delete a sheet",
  undo_step: "Undoing its own change",
};

/** What an agent does right now, with the cells its call names. */
export const doingWords = (tool: string, sheet?: string, range?: string): string =>
  `${DOING_NOW[tool] ?? "Working"}${range ? ` in ${sheet ? `${sheet}!` : ""}${range}` : sheet ? ` in ${sheet}` : ""}`;

/** The last thing an agent did, from the tool it called. */
export function didWords(tool: string, ok: boolean): string {
  return ok ? DOING[tool] ?? capital(tool.replace(/_/g, " ")) : couldNot(tool);
}

const BASE: Record<string, string> = { Listed: "list", Looked: "look", Read: "read", Ran: "run", Checked: "check", Waited: "wait", Searched: "search", Took: "take",
  Wrote: "write", Formatted: "format", Added: "add", Made: "make", Changed: "change", Undid: "undo" };
/** What an agent tried and did not get done: "Could not read orders!A1:B2". */
export function couldNot(tool: string, sheet?: string, range?: string): string {
  const at = range ? `${sheet ? `${sheet}!` : ""}${range}` : "";
  if (/^delete_/.test(tool)) return (DOING[tool] ?? "").replace("Asked to delete", "Did not delete");
  if (tool === "set_view") return "Could not sort or filter a table";
  const did = DOING[tool], [first, ...rest] = (did ?? "").split(" ");
  if (!did || !BASE[first]) return `Could not do this: ${tool.replace(/_/g, " ")}`;
  // The address stands for "cells" and "a sheet".
  return at && /^(cells|a sheet)$/.test(rest.join(" ")) ? `Could not ${BASE[first]} ${at}` : `Could not ${BASE[first]} ${rest.join(" ")}${at ? ` in ${at}` : sheet ? ` in ${sheet}` : ""}`;
}

// ------------------------------------------------------------------ places

/** Cells of a sheet; `r1` or `c1` is Infinity for whole columns or rows. */
export interface Span { r0: number; c0: number; r1: number; c1: number }

const COLUMN = (letters: string): number => [...letters.toUpperCase()].reduce((v, ch) => v * 26 + ch.charCodeAt(0) - 64, 0) - 1;

/** `A1:B4`, `C5`, `E:E` or `2:4`, or several with commas between them. */
export function spansOf(range: string): Span[] {
  return range.replace(/\$/g, "").split(",").flatMap((part): Span[] => {
    const [a, b = a] = part.trim().split(":");
    const from = /^([A-Za-z]{0,3})(\d*)$/.exec(a), to = /^([A-Za-z]{0,3})(\d*)$/.exec(b);
    if (!from || !to || (!from[1] && !from[2])) return [];
    return [{
      r0: from[2] ? Number(from[2]) - 1 : 0, r1: to[2] ? Number(to[2]) - 1 : Infinity,
      c0: from[1] ? COLUMN(from[1]) : 0, c1: to[1] ? COLUMN(to[1]) : Infinity,
    }];
  });
}

/** A span as an address. */
export const spanText = (s: Span): string => {
  const a = `${columnLetter(s.c0)}${s.r0 + 1}`, b = `${columnLetter(s.c1)}${s.r1 + 1}`;
  return a === b ? a : `${a}:${b}`;
};

/** The columns a change deletes, by table and name: their places carry no address. */
export function deletedColumns(e: SheetEffect): { table: string; column: string }[] {
  return e.deleted.flatMap((d) => { const m = /column “(.+?)” of “(.+?)”/.exec(d); return m ? [{ column: m[1], table: m[2] }] : []; });
}

/** Whether a step left cells to mark. A step that deleted something left none at its place. */
export const leavesMarks = (e: SheetEffect | undefined): e is SheetEffect =>
  !!e && !e.rows_deleted && !e.columns_deleted && !e.sheets_deleted && !e.deleted.length;
