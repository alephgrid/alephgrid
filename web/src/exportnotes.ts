// What the export dialog says before a file of all sheets is made: first the rows that do not fit,
// then what is left out and what is written in another form.

import { counted, formatCount } from "./format";
import { icon } from "./icons";
import type { ExportNote, ExportNotes } from "./protocol";
import { el, moreBelow } from "./ui";

/** Notes shown of each list. */
const SHOWN = 40;

export function exportParts(said: ExportNotes, ods: boolean): { warning: HTMLElement; status: HTMLElement; lists: HTMLElement; described(): string | null; show(tables: boolean): void } {
  const warning = el("div", { class: "export-cut", id: "export-cut", role: "note", hidden: true }), lists = el("div", { class: "export-notes" });
  const cut = said.tables.filter((t) => t.written < t.rows), rows = cut.reduce((n, t) => n + t.rows - t.written, 0);
  const list = (title: string, notes: ExportNote[]) => {
    if (!notes.length) return [];
    const id = `export-${title === "Left out" ? "lost" : "changed"}`, more = notes.length - SHOWN;
    return [el("section", { class: "dialog-lost" }, el("h3", { id }, title),
      moreBelow(el("ul", { tabindex: "0", "aria-labelledby": id }, ...notes.slice(0, SHOWN).map((n) => el("li", {}, n.text.replace(/\.$/, ""))), more > 0 ? el("li", {}, `and ${formatCount(more)} more`) : null)))];
  };
  // What the other answer changes, for those who do not see the lists change.
  const status = el("p", { class: "sr-only", role: "status" });
  let shown: boolean | null = null;
  const show = (tables: boolean) => {
    if (shown === tables) return;
    warning.hidden = !tables || !rows;
    if (!warning.hidden) {
      const which = cut.slice(0, 3).map((t) => `${t.table} keeps its first ${formatCount(t.written)} of ${formatCount(t.rows)}`), more = cut.length - which.length;
      warning.replaceChildren(icon("warning"), el("div", {}, el("strong", {}, `${counted(rows, "row")} will not be in the file`),
        el("p", {}, `${which.join("; ")}${more > 0 ? `; and ${counted(more, "more table")}` : ""}. For every row, export the table as CSV or Parquet.`)));
    }
    const notes = said.notes.filter((n) => tables || !n.tables);
    const without: ExportNote[] = !tables && said.tables.length ? [{ text: `${counted(said.tables.length, "table")}: ${said.tables.slice(0, 5).map((t) => t.table).join(", ")}${said.tables.length > 5 ? " and more" : ""}`, lost: true }] : [];
    const names = said.tables.slice(0, 5).map((t) => t.table).join(", ");
    if (shown !== null) {
      status.textContent = !tables ? (names ? `The tables are left out: ${names}${said.tables.length > 5 ? " and more" : ""}.` : "Only the sheets are in the file.")
        : warning.hidden ? "Each table is a sheet of the file, with every row." : [...warning.querySelectorAll("strong, p")].map((x) => x.textContent!.replace(/\.?$/, ".")).join(" ");
    }
    shown = tables;
    lists.replaceChildren(...list("Left out", [...without, ...notes.filter((n) => n.lost)]), ...list(ods ? "Changed in OpenDocument" : "Changed in Excel", notes.filter((n) => !n.lost)));
  };
  return { warning, status, lists, described: () => (warning.hidden ? null : warning.id), show };
}
