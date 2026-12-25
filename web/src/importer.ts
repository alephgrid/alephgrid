// A file on its way into a workbook (2.05), as a pane of the Get data dialog (shell/getdata.ts):
// upload with progress → the first rows with a type for each column → import with progress and
// a stop button → errors that say what to fix, retried without uploading again.

import { api, HttpError, stageUpload } from "./api";
import { formatCount, formatValue, isNumericKind } from "./format";
import { decimalsOf, plainFormat, plainText } from "./plainnumbers";
import { icon } from "./icons";
import { TABLE_NAME_HINT } from "./names";
import type { ColumnType, FilePreview, Imported, ImportProblem, ImportRequest, Kind, PreviewColumn, UploadCreated } from "./types";
import { el, markInvalid } from "./ui";
import { selectBox, type Select } from "./shell/dropdown";

/** The files the server reads. */
export const IMPORT_ACCEPT = ".csv,.tsv,.txt,.parquet,.arrow,.arrows,.feather,.json,.jsonl,.ndjson,.gz,.xlsx,.ods";

/** The part of the dialog around a pane: the line and the main button at its foot. */
export interface PaneFrame {
  body: HTMLElement;
  /** The line at the left of the foot. */
  note(text: string): void;
  /** What the main button does; null while there is nothing to add. */
  primary(run: (() => void) | null, label?: string): void;
  /** Work that must end first: the main button and the list of sources wait for it. `cancel`
   *  names the Cancel button meanwhile, and `words` are read out. */
  working(on: boolean, cancel?: string, words?: string): void;
}

export interface Pane {
  /** The dialog closes or shows another source: stop, and leave nothing on the server. */
  leave(): void;
  /** Cancel was pressed: true when the pane used it to stop its own work. */
  cancel?(): boolean;
}

/** Friendly names for the type choices. */
export const TYPE_LABELS: Record<string, string> = {
  VARCHAR: "Text",
  BIGINT: "Whole number",
  DOUBLE: "Number",
  "DECIMAL(18,2)": "Decimal, 2 places",
  "DECIMAL(38,10)": "Decimal, 10 places",
  BOOLEAN: "True/false",
  DATE: "Date",
  TIMESTAMP: "Date and time",
  TIMESTAMPTZ: "Date and time with zone",
  TIME: "Time",
};

/** What the chosen type does to the values of a column that it changes. */
function changeWords(c: PreviewColumn): string {
  const { count, of_first, from, to } = c.changes!, one = count === 1;
  return `${formatCount(count)} ${one ? "value" : "values"}${of_first ? ` in the first ${formatCount(of_first)} rows` : ""} would change as “${TYPE_LABELS[c.sql_type] ?? c.sql_type}”: ${from} becomes ${to}. Choose another type to keep ${one ? "it" : "them"}. `;
}

function kindOf(sqlType: string): Kind {
  const t = sqlType.toUpperCase();
  if (["BIGINT", "INTEGER", "SMALLINT", "TINYINT", "HUGEINT", "UBIGINT"].includes(t)) return "int";
  if (t === "DOUBLE" || t === "FLOAT" || t.startsWith("DECIMAL")) return "number";
  if (t === "BOOLEAN") return "bool";
  if (t === "DATE") return "date";
  if (t.startsWith("TIMESTAMP")) return "datetime";
  if (t === "TIME") return "time";
  return "text";
}

function bytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 ** 2) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 ** 3) return `${(n / 1024 ** 2).toFixed(1)} MB`;
  return `${(n / 1024 ** 3).toFixed(2)} GB`;
}

/** The choices for the decimal mark; the first leaves it to the reader. */
/** A warning in the words of the menus: the list of links has a menu item of its own. */
const said = (warning: string) => warning.replace("and Links lists them.", "and Formulas, Links to other workbooks lists them.");
const MARKS = (auto: string): [string, string][] => [["", auto], [".", "Point (12.5)"], [",", "Comma (12,5)"]];

/** Take one file through upload, preview and import. `done` gets what was imported; `reset` goes
 *  back to choosing a file. */
export function filePane(workbookId: string, file: File, frame: PaneFrame, done: (r: Imported) => void, reset: () => void): Pane {
  let left = false;
  let staged: UploadCreated | null = null;
  let job: string | null = null;
  /** The import that was asked to stop. */
  let stopping: string | null = null;
  let imported = false;

  const bar = el("progress", { max: 1, value: 0, "aria-label": `Uploading ${file.name}` }) as HTMLProgressElement;
  const label = el("p", { class: "muted", role: "status" }, `Uploading ${file.name} (${bytes(file.size)})…`);
  frame.body.replaceChildren(el("div", { class: "gd-upload", "data-testid": "upload-dialog" }, fileLine(file.name, bytes(file.size)), bar, label));
  frame.note("The file itself is never changed.");
  frame.primary(null);

  const upload = stageUpload(workbookId, file, (f) => {
    // The upload is done before the server has read the file: no share of that is known.
    if (f < 1) { bar.value = f; label.textContent = `Uploading · ${Math.round(f * 100)}%`; }
    else { bar.removeAttribute("value"); label.textContent = "Reading the first rows…"; }
  });
  upload.done.then(
    (s) => {
      if (left) { api.cancelUpload(workbookId, s.upload_id).catch(() => {}); return; }
      staged = s;
      review(s);
    },
    (e) => {
      if (left || (e instanceof DOMException && e.name === "AbortError")) return;
      const again = el("button", { class: "btn btn-small", type: "button", onclick: reset }, "Choose another file");
      frame.body.replaceChildren(fileLine(file.name, bytes(file.size)),
        el("div", { class: "dialog-error", role: "alert" }, `${file.name} could not be read. ${(e as Error).message}`), el("div", {}, again));
      again.focus();
    },
  );

  function fileLine(name: string, detail: string): HTMLElement {
    return el("div", { class: "gd-file" }, icon("file"), el("strong", {}, name), el("span", { class: "muted" }, detail));
  }

  function review(s: UploadCreated): void {
    const preview = s.preview;
    const error = el("div", { class: "dialog-error", role: "alert" });
    const fixes = el("div", { class: "import-fixes" });
    const progressBar = el("progress", { max: 100, "aria-label": "Import progress" }) as HTMLProgressElement;
    const progressText = el("span", { class: "muted" });
    const progress = el("div", { class: "import-progress", hidden: true }, progressBar, progressText);
    const other = el("button", { class: "btn btn-small", type: "button", onclick: reset }, "Choose another file");
    /** The column whose type the last refusal is about (U.11a), until it is changed. */
    let invalid: Select | null = null;
    const clearInvalid = () => { if (invalid) { markInvalid(invalid, false); invalid = null; } };
    let nameInput: HTMLInputElement | null = null;
    const selects = new Map<string, Select>();
    let current: FilePreview | null = null;
    /** The first rows with the types the reader found: what the file says. */
    let asRead: FilePreview | null = null;
    const table = el("div", { class: "gd-preview", tabindex: "0", role: "region", "aria-label": "First rows" });
    /** What the chosen types would change in the file's values. */
    const changed = el("p", { class: "import-changes", role: "status" });
    const content: HTMLElement[] = [];
    /** What the reader is told about a CSV file, or which sheets of an Excel file to take. */
    let reading: Pick<ImportRequest, "delimiter" | "header" | "encoding" | "sheets" | "decimal"> = s.encoding ? { encoding: s.encoding } : {};
    const settings: (Select | HTMLInputElement)[] = [];
    let detail = bytes(s.size_bytes);
    /** Shows what the reader worked out by itself. */
    let guessed: (p: FilePreview) => void = () => {};

    if (preview.kind === "sheets") {
      const n = preview.sheets.length;
      detail += ` · ${n} sheet${n === 1 ? "" : "s"}`;
      content.push(
        el("ul", { class: "gd-sheets" }, ...preview.sheets.map((x) => {
          const facts = el("span", { class: "muted" }, x.rows ? `${formatCount(x.rows)} rows · ${formatCount(x.columns)} columns` : "Empty");
          if (n < 2) return el("li", {}, icon("sheet"), el("span", {}, x.name), facts);
          const box = el("input", { type: "checkbox", checked: true, onchange: () => chooseSheets(preview.sheets.map((y) => y.name)) }) as HTMLInputElement;
          settings.push(box);
          return el("li", {}, el("label", {}, box, icon("sheet"), el("span", {}, x.name), facts));
        })),
        preview.warnings.length
          ? el("div", { class: "import-note", role: "note" }, icon("file"), el("div", {}, el("strong", {}, "Not everything in this file comes across"),
            preview.warnings.length === 1 ? el("p", {}, said(preview.warnings[0])) : el("ul", {}, ...preview.warnings.map((w) => el("li", {}, said(w))))))
          : el("p", { class: "muted" }, "Everything in this file comes across."));
      sheetNote(n);
    } else {
      const p = preview.preview;
      detail += ` · ${p.format} · ${formatCount(p.columns.length)} column${p.columns.length === 1 ? "" : "s"}`;
      nameInput = el("input", { name: "table", value: p.suggested_name.trim().replace(/[\s-]+/g, "_"), spellcheck: false, autocomplete: "off" }) as HTMLInputElement;
      content.push(el("label", { class: "field gd-name" }, el("span", {}, "Table name"), nameInput, el("small", {}, TABLE_NAME_HINT)), changed, table);
      nameInput.addEventListener("change", () => { nameInput!.value = nameInput!.value.trim().replace(/[\s-]+/g, "_"); });
      if (p.format === "CSV") content.push(readingOptions());
      renderTable(p);
      frame.note("Opens as a table on a new sheet. You can edit it; the file is not changed.");
    }

    function sheetNote(n: number): void {
      frame.note(`Opens as ${n === 1 ? "a new sheet" : `${formatCount(n)} new sheets`}, with formulas and formats.`);
    }

    /** Take only the ticked sheets. */
    function chooseSheets(names: string[]): void {
      const taken = names.filter((_, i) => (settings[i] as HTMLInputElement).checked);
      reading = taken.length === names.length ? {} : { sheets: taken };
      frame.primary(taken.length ? () => void submit() : null);
      if (taken.length) sheetNote(taken.length); else frame.note("Choose at least one sheet.");
    }

    /** How to read a CSV file, for one that was guessed wrong. */
    function readingOptions(): HTMLElement {
      const choice = (label: string, options: [string, string][]) => {
        const select = selectBox({ "aria-label": label, onchange: () => {
          reading = {
            ...(separator.value ? { delimiter: separator.value } : {}),
            ...(first.value ? { header: first.value === "names" } : {}),
            ...(encoding.value ? { encoding: encoding.value } : {}),
            ...(decimal.value ? { decimal: decimal.value } : {}),
          };
          // Read differently, the columns are other columns: their types are worked out again.
          selects.clear();
          current = asRead = null;
          invalid = null;
          void repreview();
        } }, ...options.map(([v, t]) => el("option", { value: v }, t))) as Select;
        select.value = "";
        settings.push(select);
        return select;
      };
      const separator = choice("Separator", [["", "Found automatically"], [",", "Comma"], [";", "Semicolon"], ["\t", "Tab"], ["|", "Vertical bar"]]);
      const first = choice("First row is", [["", "Found automatically"], ["names", "Column names"], ["data", "A row of data"]]);
      const decimal = choice("Decimal mark", MARKS("Found automatically"));
      const encoding = choice("Text encoding", [["", "UTF-8"], ["utf-16", "UTF-16"], ["latin-1", "Latin-1 (Western European)"]]);
      encoding.value = s.encoding ?? "";
      const field = (label: string, select: Select) => el("div", { class: "field", style: "grid-column: span 6" }, el("span", {}, label), select);
      // A comma worked out from the numbers is a guess: say so where it shows, with the way to change it.
      const line = el("p", { class: "gd-line gd-guess", role: "note", hidden: true }, "Decimal mark: Comma, guessed from the numbers in the file.",
        el("button", { class: "btn btn-ghost btn-small", type: "button", onclick: () => {
          more.open = true;
          more.scrollIntoView({ block: "end" });
          decimal.focus({ preventScroll: true });
          // A list closes when what is behind it scrolls, so it opens once the pane has come to rest.
          requestAnimationFrame(() => requestAnimationFrame(() => decimal.click()));
        } }, "Change"));
      content.push(line);
      guessed = (p) => {
        line.hidden = p.guessed_decimal !== ",";
        const now = decimal.value;
        decimal.setOptions(...MARKS(line.hidden ? "Found automatically" : "Comma (12,5), guessed").map(([v, t]) => el("option", { value: v }, t)));
        decimal.value = now;
      };
      const more = el("details", { class: "gd-more", ontoggle: (e: Event) => { const d = e.currentTarget as HTMLDetailsElement; if (d.open) d.scrollIntoView({ block: "end" }); } }, el("summary", {}, "Reading options"),
        el("div", { class: "gd-grid" }, field("Separator", separator), field("First row is", first), field("Decimal mark", decimal), field("Text encoding", encoding))) as HTMLDetailsElement;
      return more;
    }

    /** Nothing was read: no names of columns either, only the one the reader made up. */
    function emptyFile(p: FilePreview): boolean { return !p.rows.length && p.columns.length === 1 && p.columns[0].name === "column0"; }

    /** Add, while there is something to add. */
    function offer(): void { frame.primary(current && emptyFile(current) ? null : () => void submit()); }

    function renderTable(p: FilePreview): void {
      current = p;
      offer();
      asRead ??= p;
      guessed(p);
      const numeric = p.columns.map((c) => !["text", "bool"].includes(kindOf(c.sql_type)));
      const head = p.columns.map((c, i) => {
        let select = selects.get(c.name);
        if (!select) {
          const choices = [...p.type_choices];
          if (!choices.includes(c.detected)) choices.unshift(c.detected);
          select = selectBox({ "aria-label": `Type of ${c.name}`, "data-column": c.name,
            onchange: () => { clearInvalid(); void repreview(); } },
          ...choices.map((t) => el("option", { value: t }, TYPE_LABELS[t] ?? t))) as Select;
          select.value = c.sql_type;
          selects.set(c.name, select);
        }
        return el("th", { scope: "col", class: numeric[i] ? "num" : "" }, el("div", { class: "gd-col" }, c.name), select);
      });
      // Numbers are written as the table's cells will write them.
      const columns = p.columns.map((c) => ({ name: c.name, sql_type: c.sql_type, kind: kindOf(c.sql_type) }));
      const formats = columns.map((c, i) => plainFormat(c, decimalsOf(p.rows.map((r) => r[i]))));
      const rows = p.rows.map((r) => el("tr", {}, ...r.map((v, i) => el("td", { class: numeric[i] ? "num" : "" },
        v !== null && isNumericKind(columns[i].kind) ? plainText(v, columns[i], formats[i]) : formatValue(v, columns[i].kind)))));
      const focused = (document.activeElement as HTMLElement | null)?.dataset?.column;
      table.replaceChildren(el("table", { class: "result-table" },
        el("caption", {}, p.rows.length ? `First ${formatCount(p.rows.length)} rows, as they will be added. Change a type if it was read wrong.${rounded(p)}` : emptyFile(p) ? "This file is empty, or it holds no table: there is nothing to add." : "This file has no rows, only columns."),
        el("thead", {}, el("tr", {}, ...head)), el("tbody", {}, ...rows)));
      changed.replaceChildren(...p.columns.filter((c) => c.changes).map((c) => el("span", {}, el("strong", {}, `${c.name}: `), changeWords(c))));
      // The type controls moved into the new header: keep the keyboard where it was.
      if (focused) selects.get(focused)?.focus();
    }

    /** Whole numbers lose what stands after the decimal mark: said with the first one that does. */
    function rounded(p: FilePreview): string {
      for (const [i, c] of p.columns.entries()) {
        if (!/INT$/.test(c.sql_type) || !asRead || /INT$/.test(asRead.columns[i]?.sql_type ?? "")) continue;
        const at = asRead.rows.findIndex((r) => r[i] !== null && r[i] !== "" && !Number.isInteger(Number(r[i])));
        if (at >= 0 && p.rows[at]) return ` ${c.name} is rounded to whole numbers: ${String(asRead.rows[at][i])} becomes ${String(p.rows[at][i])}.`;
      }
      return "";
    }

    /** The rows on screen could not be read with the type that was chosen for a column: they are
     *  not what will be added, and those that do not fit are marked. */
    function markMisfits(column: string, misfits?: ImportProblem["misfits"]): void {
      const i = current?.columns.findIndex((c) => c.name === column) ?? -1, caption = table.querySelector("caption");
      if (i < 0 || !caption || !current) return;
      const type = selects.get(column)!.value;
      // The server tried every value: the same rule as the import's, whatever the type.
      const rows = new Set(misfits?.rows), wrong = current.rows.map((_, at) => rows.has(at));
      table.querySelectorAll("tbody tr").forEach((tr, at) => {
        const cell = tr.children[i];
        cell.classList.toggle("gd-misfit", wrong[at]);
        if (wrong[at]) cell.setAttribute("title", `Does not fit ${TYPE_LABELS[type] ?? type}`); else cell.removeAttribute("title");
      });
      const n = wrong.filter(Boolean).length, all = misfits?.count ?? 0, of = misfits?.of_first ? ` in the first ${formatCount(misfits.of_first)} rows` : " in the whole file";
      const said = n ? `${formatCount(n)} of them ${n === 1 ? "does" : "do"} not fit the type chosen for ${column}${all > n ? `, ${formatCount(all)}${of}` : ""}`
        : all ? `${all === 1 ? "A later value does" : `${formatCount(all)} later values do`} not fit the type chosen for ${column}` : `A value does not fit the type chosen for ${column}`;
      caption.textContent = `First ${formatCount(current.rows.length)} rows, as they are in the file. ${said}, so nothing can be added yet.`;
    }

    function types(): ColumnType[] {
      return (current?.columns ?? []).filter((c) => selects.get(c.name)!.value !== c.detected)
        .map((c) => ({ name: c.name, sql_type: selects.get(c.name)!.value }));
    }

    let previewSeq = 0;
    async function repreview(): Promise<void> {
      const seq = ++previewSeq;
      error.textContent = "";
      fixes.replaceChildren();
      try {
        const p = await api.previewUpload(workbookId, s.upload_id, { types: types(), ...reading });
        if (seq === previewSeq && !left && p.kind === "table") renderTable(p.preview);
      } catch (e) {
        if (seq === previewSeq && !left) showError(e, repreview);
      }
    }

    /** `again` is what was refused: the preview or the import. */
    function showError(e: unknown, again: () => Promise<void>): void {
      const problem: ImportProblem | undefined = e instanceof HttpError ? e.problem : undefined;
      const type = problem?.column ? selects.get(problem.column)?.value : undefined;
      // The server names SQL types; the choices here have plain names.
      error.textContent = type && problem?.value !== undefined
        ? `${problem.line ? `Line ${formatCount(problem.line)}: ` : ""}“${problem.value}” in ${problem.column} cannot be read as “${TYPE_LABELS[type] ?? type}”. Choose another type, or fix the file.`
        : (e as Error).message;
      fixes.replaceChildren();
      if (problem?.column && problem.suggested_type && selects.has(problem.column)) {
        const column = problem.column, type = problem.suggested_type;
        fixes.append(el("button", { class: "btn btn-small", type: "button", onclick: () => {
          selects.get(column)!.value = type;
          clearInvalid();
          void again();
        } }, `Read “${column}” as ${TYPE_LABELS[type] ?? type}`));
      }
      // The column's type is the refused field: marked, described by the error, focused.
      clearInvalid();
      const select = problem?.column ? selects.get(problem.column) : undefined;
      if (select) { invalid = select; markInvalid(select, error); markMisfits(problem!.column!, problem!.misfits); }
    }

    async function pollProgress(id: string): Promise<void> {
      const started = performance.now();
      while (job === id && !left) {
        try {
          const st = await api.jobStatus(workbookId, id);
          const seconds = `${((performance.now() - started) / 1000).toFixed(0)} s`;
          if (stopping === id) {
            progressBar.removeAttribute("value");
            progressText.textContent = "Stopping…";
          } else if (st.running && st.percentage !== undefined) {
            progressBar.value = st.percentage;
            progressText.textContent = `${Math.round(st.percentage)}% · ${seconds}`;
          } else {
            progressBar.removeAttribute("value");
            progressText.textContent = seconds;
          }
        } catch { /* keep polling */ }
        await new Promise((r) => setTimeout(r, 250));
      }
    }

    /** While the import runs nothing about it can be changed. */
    const hold = (on: boolean) => {
      // Before the field that has the focus is turned off: the button takes it then.
      frame.working(on, on ? "Stop" : undefined, `Adding ${file.name} to the workbook…`);
      for (const x of selects.values()) x.disabled = on;
      for (const x of settings) x.disabled = on;
      if (nameInput) nameInput.disabled = on;
      other.disabled = on;
      progress.hidden = !on;
    };

    async function submit(): Promise<void> {
      if (job) return;
      error.textContent = "";
      fixes.replaceChildren();
      const id = job = `import-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
      hold(true);
      void pollProgress(id);
      try {
        const result = await api.importUpload(workbookId, s.upload_id, { table: nameInput?.value.trim() || undefined, types: types(), job: id, ...reading });
        imported = true;
        job = null;
        hold(false);
        done(result);
      } catch (e) {
        job = null;
        if (left) return;
        hold(false);
        showError(e, submit);
      }
    }

    frame.body.replaceChildren(el("form", { class: "gd-form", "data-testid": "import-dialog", onsubmit: (e: Event) => { e.preventDefault(); void submit(); } },
      el("div", { class: "gd-line" }, fileLine(s.filename, detail), other), ...content, progress, el("div", { class: "gd-refused" }, error, fixes)));
    offer();
    nameInput?.focus();
    nameInput?.select();
    if (!nameInput) other.focus();
  }

  /** Stop the running import. The request to stop can overtake the import's own, and is then
   *  refused: ask again until it is accepted or the import has ended. */
  async function stopImport(id: string): Promise<void> {
    if (stopping === id) return;
    stopping = id;
    while (job === id) {
      try { return await api.cancelJob(workbookId, id); } catch { /* not there yet, or already finishing */ }
      await new Promise((r) => setTimeout(r, 100));
    }
  }

  return {
    leave: () => {
      left = true;
      if (job) void stopImport(job);
      if (!staged) upload.abort();
      else if (!imported) api.cancelUpload(workbookId, staged.upload_id).catch(() => {});
    },
    // Stop the running import; the preview stays, to retry or leave.
    cancel: () => {
      if (!job) return false;
      void stopImport(job);
      return true;
    },
  };
}
