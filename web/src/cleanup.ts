// Two dialogs that clean up in place: remove repeated rows, and split a column of text into
// several. Both show what they will do before they do it, and undo as one step.
import type { Rpc } from "./api";
import { columnLetter, formatCount } from "./format";
import type { CellArea, Repeats, SplitBy, SplitPlace } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { busy, dialogParts, el, isBusy, openModal, toast, type ToastAction } from "./ui";

/** What is selected: cells of a sheet, or a Table with its stored columns. */
export type CleanTarget =
  | { kind: "cells"; sheet: number; area: CellArea; label: string; names: string[]; headers: string[] | null }
  | { kind: "table"; table: string; columns: string[]; column: string | null };

export interface CleanDone {
  /** Before a split: move charts out of the way of `count` new columns, from sheet column
   *  `column`, or right of the Table when that is left out. */
  room: (count: number, column?: number) => Promise<void>;
  /** Read again what changed. */
  changed: () => Promise<void>;
  /** The Undo of a message about the change just made. */
  back: () => ToastAction;
}

interface Shell { form: HTMLFormElement; note: HTMLElement; error: HTMLElement; submit: HTMLButtonElement; close: () => void }

function shell(title: string, lede: string, submitLabel: string, body: HTMLElement[], last: HTMLElement | null, run: () => Promise<string>, back: () => ToastAction): Shell {
  const note = el("p", { class: "dialog-note", role: "status" }), error = el("div", { class: "dialog-error", role: "alert" });
  const submit = el("button", { type: "submit", class: "btn btn-primary" }, submitLabel);
  const form = el("form", { class: "dialog sheet-dialog", onsubmit: (e: Event) => {
    e.preventDefault();
    if (submit.disabled || isBusy(submit)) return;
    error.textContent = "";
    const free = busy(submit);
    run().then((said) => { modal.close(); toast(said, "success", 5000, back()); }, (x: Error) => { free(); error.textContent = x.message; });
  } }, ...dialogParts(title, [el("p", {}, lede), ...body, note, last, error],
    [el("button", { type: "button", class: "btn", onclick: () => modal.close() }, "Cancel"), submit], () => modal.close()));
  const modal = openModal(form, () => modal.close());
  return { form, note, error, submit, close: modal.close };
}

/** Run `ask` a moment after the last change; only the latest answer counts. */
function latest(ask: () => Promise<void>): () => void {
  let timer = 0;
  return () => { clearTimeout(timer); timer = window.setTimeout(() => void ask(), 180); };
}

const check = (label: string, checked: boolean) => {
  const input = el("input", { type: "checkbox" });
  input.checked = checked;
  return { input, node: el("label", { class: "side-check" }, input, el("span", {}, label)) };
};
const rename = (box: ReturnType<typeof check>, label: string) => { box.node.lastElementChild!.textContent = label; };

let lists = 0;

export function removeRepeatsDialog(rpc: Rpc, target: CleanTarget, done: CleanDone): void {
  const table = target.kind === "table";
  const header = check("First row has column names", !table && target.headers !== null);
  const boxes = (table ? target.columns : target.names).map((name) => check(name, true));
  const label = () => { if (target.kind === "cells") boxes.forEach((b, i) => rename(b, header.input.checked && target.headers?.[i] ? `${target.headers[i]} (${target.names[i]})` : `Column ${target.names[i]}`)); };
  label();
  const place = (): Repeats => target.kind === "table"
    ? { in: "table", table: target.table, columns: target.columns.filter((_, i) => boxes[i].input.checked) }
    : { in: "cells", sheet: target.sheet, area: target.area, columns: boxes.flatMap((b, i) => (b.input.checked ? [i] : [])), header: header.input.checked };
  const things = (n: number) => `${formatCount(n)} ${table ? "record" : "row"}${n === 1 ? "" : "s"}`;
  const listId = `same-${++lists}`;
  const pairs = el("div", { class: "clean-pairs" });
  const s = shell("Remove duplicates", table ? `Table ${target.table}. The first of each stays and the later ones are deleted. You can undo this.`
    : `The first of each stays. Cells below a removed row in ${target.label} move up; other columns stay as they are. You can undo this.`, "Remove", [
    ...(table ? [] : [header.node]),
    el("div", { class: "field" }, el("span", { id: listId }, `Two ${table ? "records" : "rows"} are the same when these columns match`),
      el("div", { class: "clean-columns", role: "group", "aria-labelledby": listId }, ...boxes.map((b) => b.node))),
  ], pairs, async () => {
    const n = await rpc.call("remove_repeats", { place: place() });
    await done.changed();
    return `${things(n.repeated)} removed, ${formatCount(n.rows - n.repeated)} left`;
  }, done.back);
  const name = (n: number) => { s.submit.textContent = n ? `Remove ${things(n)}` : "Remove"; s.submit.disabled = !n; };
  let seq = 0;
  const look = latest(async () => {
    const mine = ++seq;
    if (!boxes.some((b) => b.input.checked)) { s.note.textContent = "Choose at least one column."; pairs.replaceChildren(); name(0); return; }
    try {
      const n = await rpc.call("count_repeats", { place: place() });
      if (mine !== seq) return;
      s.note.textContent = n.repeated ? `${formatCount(n.repeated)} of ${things(n.rows)} will be removed.` : `No duplicates among ${things(n.rows)}.`;
      const row = (at: number | null | undefined) => (typeof at === "number" ? `Row ${formatCount(at + 1)}` : "A row the filter hides");
      pairs.replaceChildren(...(n.pairs.length ? [el("ul", {}, ...n.pairs.map((p) => el("li", {}, `${row(p.removed)} is removed, the same as ${row(p.kept).replace(/^[RA]/, (x) => x.toLowerCase())}: ${p.values.map((v) => v || "empty").join(", ")}`))),
        ...(n.repeated > n.pairs.length ? [el("p", {}, `and ${formatCount(n.repeated - n.pairs.length)} more`)] : [])] : []));
      name(n.repeated);
    } catch (e) { if (mine === seq) s.error.textContent = (e as Error).message; }
  });
  s.form.addEventListener("change", () => { s.error.textContent = ""; s.submit.disabled = true; label(); look(); });
  s.submit.disabled = true;
  look();
  boxes[0]?.input.focus();
}

const MARKS: [string, string][] = [[",", "Comma"], [";", "Semicolon"], [" ", "Space"], ["\t", "Tab"], ["|", "Bar |"], ["-", "Hyphen"], ["custom", "Other text…"], ["widths", "Fixed widths…"]];
/** As many whole rows as the preview shows. */
const SHOWN = 7;

export function splitColumnDialog(rpc: Rpc, target: CleanTarget, sample: string, done: CleanDone): void {
  const guess = MARKS.find(([m]) => m.length === 1 && sample.includes(m))?.[0] ?? ",";
  const by = selectBox({ "aria-label": "Split at" }, ...MARKS.map(([value, label]) => el("option", { value }, label)));
  by.value = guess;
  const text = el("input", { type: "text", maxlength: "20", "aria-label": "Text to split at" });
  const widths = el("input", { type: "text", placeholder: "3, 8", "aria-label": "Characters before each split" });
  const merge = check("Treat repeated separators as one", guess === " ");
  const column = target.kind === "table" ? selectBox({ "aria-label": "Column" }, ...target.columns.map((c) => el("option", { value: c }, c))) : null;
  if (column && target.kind === "table") column.value = target.column ?? target.columns[0];
  const textField = el("label", { class: "field" }, el("span", {}, "Text to split at"), text);
  const widthField = el("label", { class: "field" }, el("span", {}, "Split after these characters"), widths, el("small", {}, "3, 8 makes three parts: the first 3 characters, the next 5, and the rest."));
  // The name of a column is not split with its values.
  const header = check("First row has column names", target.kind === "cells" && target.area.rows > 1 && target.headers !== null);
  const replace = check("", false);
  replace.node.hidden = true;
  const preview = el("div", { class: "clean-preview", tabindex: "0", role: "region", "aria-label": "Preview" });
  const place = (): SplitPlace => {
    if (target.kind === "table") return { in: "table", table: target.table, column: column!.value };
    const { area } = target;
    return { in: "cells", sheet: target.sheet, area, header: header.input.checked };
  };
  const spec = (): SplitBy => by.value === "widths" ? { by: "widths", at: widths.value.split(/[\s,;]+/).filter(Boolean).map(Number).filter(Number.isInteger) } : { by: "delimiter", text: by.value === "custom" ? text.value : by.value, merge: merge.input.checked };
  const from = () => (target.kind === "table" ? column!.value : target.headers && header.input.checked ? target.headers[0] : target.label);
  let blocked = 0, parts = 0, names: string[] = [];
  const s = shell("Split text to columns", target.kind === "table" ? `Table ${target.table}. The column stays; calculated columns beside it hold the parts, for later records too.` : `Cells ${target.label}. The first part stays in place and the others go to the right.`, "Split", [
    ...(column ? [el("label", { class: "field" }, el("span", {}, "Column"), column)] : []),
    el("label", { class: "field" }, el("span", {}, "Split at"), by), textField, widthField, merge.node,
    ...(target.kind === "cells" && target.area.rows > 1 ? [header.node] : []), preview,
  ], replace.node, async () => {
    if (target.kind === "cells") await done.room(parts - 1, target.area.column + 1); else await done.room(parts);
    const p = await rpc.call("split_column", { place: place(), by: spec(), replace: replace.input.checked, ...(names.length ? { names } : {}) });
    await done.changed();
    return `${from()} split into ${p.parts} columns`;
  }, done.back);
  const ready = () => { s.submit.disabled = parts < 2 || (blocked > 0 && !replace.input.checked); };
  let seq = 0;
  const look = latest(async () => {
    const mine = ++seq;
    const b = spec();
    if (b.by === "delimiter" ? !b.text : !b.at.length) { preview.replaceChildren(); s.note.textContent = b.by === "delimiter" ? "Type the text to split at." : "Type where to split."; return; }
    try {
      const p = await rpc.call("preview_split", { place: place(), by: b });
      if (mine !== seq) return;
      parts = p.parts; blocked = p.replaces; names = p.names;
      const rows = p.rows.slice(0, SHOWN);
      preview.replaceChildren(el("table", {}, el("thead", {}, el("tr", {}, ...Array.from({ length: Math.max(1, parts) }, (_, i) => el("th", { scope: "col" }, names[i] ?? `Part ${i + 1}`)))),
        el("tbody", {}, ...rows.map((r) => el("tr", {}, ...Array.from({ length: Math.max(1, parts) }, (_, i) => el("td", {}, r[i] ?? "")))))));
      s.note.textContent = parts < 2 ? "Nothing to split: every text stays in one part." : `${parts} columns. ${rows.length === 1 ? "First row" : `First ${rows.length} rows`} shown.`;
      replace.node.hidden = !blocked || parts < 2;
      const to = target.kind === "cells" ? [target.area.column + 1, target.area.column + parts - 1].map(columnLetter) : null;
      rename(replace, `Replace what is in ${to ? to[0] === to[1] ? `column ${to[0]}` : `columns ${to[0]} to ${to[1]}` : "the columns to the right"} (${formatCount(blocked)} filled ${blocked === 1 ? "cell" : "cells"}). Tick to continue.`);
      ready();
    } catch (e) { if (mine === seq) { preview.replaceChildren(); s.error.textContent = (e as Error).message; } }
  });
  const show = () => { textField.hidden = by.value !== "custom"; widthField.hidden = by.value !== "widths"; merge.node.hidden = by.value === "widths"; };
  const changed = (e: Event) => { if (e.target === replace.input) { ready(); return; } s.error.textContent = ""; s.submit.disabled = true; show(); look(); };
  s.form.addEventListener("change", changed);
  s.form.addEventListener("input", changed);
  s.submit.disabled = true;
  show();
  look();
  (column ?? by).focus();
}
