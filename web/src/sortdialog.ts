// The sort dialog: several levels, each by the values, the cell colour or the text colour of a
// column; and the lists that say another order than A to Z.
import "./celltools.css";
import type { Column, RangeColors, SortBy, SortList } from "./protocol";
import { icon, type IconName } from "./icons";
import { selectBox, type Select } from "./shell/dropdown";
import { colorNames } from "./filtercolors";
import { sortWords } from "./filterpopup";
import { busy, dialogParts, el, formDialog, formErrors, isBusy, openModal, toastError } from "./ui";

const DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
/** Each name followed by its short form, so that one list sorts both. */
const both = (all: string[]) => [...new Set(all.flatMap((v) => [v, v.slice(0, 3)]))];
/** Lists that every workbook has. */
const BUILT_IN: [string, string[]][] = [["Days of the week", both(DAYS)], ["Months", both(MONTHS)]];
const MOST = 64;

export interface SortHost {
  /** It is sorted and the dialog is gone, which gave the focus back to what opened it. */
  sorted(): void;
  /** What is sorted, for the head of the dialog. */
  title: string;
  /** The names of the columns, with or without a row of headings. */
  columns(header: boolean): string[];
  /** What a column holds: the words for up and down go by it. */
  kind(column: number, header: boolean): Column["kind"];
  /** Left out for a Table: it has names for its columns, and sorts by values. */
  cells?: {
    header: boolean;
    colors(column: number, header: boolean): Promise<RangeColors>;
    lists(): Promise<SortList[]>;
    saveLists(lists: SortList[]): Promise<void>;
  };
  start: SortBy[];
  /** Sort: why it could not be done, or null. */
  apply(by: SortBy[], header: boolean): Promise<string | null>;
}

const option = (value: string, text: string) => el("option", { value }, text);
const brief = (values: string[]) => { const t = values.slice(0, 4).join(", "); return values.length > 4 ? `${t}, …` : t; };

export async function sortDialog(host: SortHost): Promise<void> {
  const { cells } = host;
  let own: SortList[] = [];
  if (cells) try { own = await cells.lists(); } catch (e) { toastError(e); }
  const levels: SortBy[] = (host.start.length ? host.start : [{ column: 0 }]).map((l) => ({ ...l }));
  const header = el("input", { type: "checkbox", checked: cells?.header ?? false }), matchCase = el("input", { type: "checkbox", checked: levels.some((l) => l.match_case) });
  const list = el("ol", { class: "sort-levels", "aria-label": "Sort levels" });
  const error = el("div", { class: "dialog-error", role: "alert" }), said = el("div", { class: "sr-only", role: "status" });
  const colors = new Map<string, Promise<RangeColors>>();
  const colorsOf = (column: number) => {
    const key = `${column}:${header.checked}`;
    if (!colors.has(key)) colors.set(key, cells!.colors(column, header.checked).catch(() => ({ fill: [], text: [] })));
    return colors.get(key)!;
  };

  const order = (level: SortBy, place: HTMLElement, at: number) => {
    const label = `Order of level ${at + 1}`;
    if (level.on === "fill" || level.on === "text") {
      const which = selectBox({ "aria-label": `Color of level ${at + 1}` }, option("", "…"));
      const end = selectBox({ "aria-label": label }, option("", "On top"), option("desc", "On bottom"));
      const chip = el("span", { class: "swatch-chip", "aria-hidden": "true" });
      const paint = () => { chip.style.background = level.color ?? ""; chip.classList.toggle("fc-none", !level.color); };
      end.value = level.desc ? "desc" : "";
      end.addEventListener("change", () => { level.desc = end.value === "desc"; });
      which.addEventListener("change", () => { level.color = which.value; paint(); });
      place.replaceChildren(el("span", { class: "sort-color" }, chip, which), end);
      paint();
      void colorsOf(level.column).then((found) => {
        const all = found[level.on as "fill" | "text"];
        const name = colorNames(all);
        which.setOptions(...all.map((c) => option(c ?? "", c ? name(c) : level.on === "fill" ? "No fill" : "Automatic")));
        // The first colour people gave is the likely one.
        if (level.color === undefined || !all.includes(level.color || null)) level.color = all.find((c) => c) ?? "";
        which.value = level.color ?? "";
        paint();
      });
      return;
    }
    const lists = [...BUILT_IN.map(([, l]) => l), ...own.map((l) => l.values)], [up, down] = sortWords(host.kind(level.column, header.checked));
    const find = (values: string[]) => lists.findIndex((l) => l.length === values.length && l.every((v, i) => v === values[i]));
    const way = selectBox({ "aria-label": label }, option("asc", up), option("desc", down),
      ...(cells ? [...BUILT_IN.flatMap(([name], i) => [option(`list:${i}`, name), option(`tsil:${i}`, `${name}, reversed`)]),
        ...own.flatMap(({ values }, i) => [option(`list:${BUILT_IN.length + i}`, brief(values)), option(`tsil:${BUILT_IN.length + i}`, brief([...values].reverse()))]), option("new", "New list…")] : []));
    const show = () => { way.value = level.list ? `${level.desc ? "tsil" : "list"}:${find(level.list)}` : level.desc ? "desc" : "asc"; };
    show();
    way.addEventListener("change", async () => {
      if (way.value === "new") {
        show();
        const values = await newList();
        if (values) { level.list = values; level.desc = false; render(); }
        return;
      }
      const [kind, i] = way.value.split(":");
      level.desc = kind === "desc" || kind === "tsil";
      level.list = i === undefined ? undefined : lists[Number(i)];
    });
    place.replaceChildren(way);
  };

  const newList = async (): Promise<string[] | null> => {
    let values: string[] = [];
    const made = await formDialog("New list", [{ name: "values", label: "Values in their order, one on each line", type: "textarea", placeholder: "Low\nMedium\nHigh", hint: "Kept with the workbook, for everyone who opens it." }], "Save", async (v) => {
      values = v.values.split("\n").map((x) => x.trim()).filter(Boolean);
      if (values.length < 2) return "Enter at least two values, each on its own line.";
      const next = [...own, { values }];
      try { await cells!.saveLists(next); own = await cells!.lists(); return null; } catch (e) { return (e as Error).message; }
    }, { parts: [] });
    // As it was kept: blank lines and repeats are gone.
    return made ? own.find((l) => l.values[0] === values[0] && values.every((x) => l.values.some((y) => y.toLowerCase() === x.toLowerCase())))?.values ?? null : null;
  };

  const button = (name: IconName, label: string, off: boolean, run: () => void) =>
    el("button", { class: "icon-btn", type: "button", "aria-label": label, title: label, disabled: off, onclick: run }, icon(name));
  const move = (at: number, by: number) => {
    levels.splice(at + by, 0, ...levels.splice(at, 1));
    render();
    said.textContent = `Level ${at + 1} is now level ${at + by + 1}`;
    const row = list.children[at + by], [up, down] = row.querySelectorAll<HTMLButtonElement>(".icon-btn");
    (by < 0 ? (up.disabled ? down : up) : down.disabled ? up : down).focus();
  };
  const render = () => {
    const names = host.columns(header.checked);
    list.replaceChildren(...levels.map((level, at) => {
      const column = selectBox({ "aria-label": `Column of level ${at + 1}` }, ...names.map((n, i) => option(String(i), n)));
      column.value = String(level.column);
      const place = el("div", { class: "sort-order" });
      column.addEventListener("change", () => { level.column = Number(column.value); if (level.on && level.on !== "value") level.color = undefined; order(level, place, at); });
      let on: Select | null = null;
      if (cells) {
        on = selectBox({ "aria-label": `Sort level ${at + 1} on` }, option("value", "Values"), option("fill", "Cell color"), option("text", "Text color"));
        on.value = level.on ?? "value";
        on.addEventListener("change", () => { level.on = on!.value as SortBy["on"]; level.list = level.color = undefined; level.desc = false; order(level, place, at); });
      }
      order(level, place, at);
      return el("li", { class: `sort-level${cells ? "" : " sort-level-table"}` }, el("span", { class: "sort-by" }, at ? "Then by" : "Sort by"), column, on, place,
        el("span", { class: "sort-moves" },
          button("arrowUp", `Move level ${at + 1} up`, at === 0, () => move(at, -1)),
          button("arrowDown", `Move level ${at + 1} down`, at === levels.length - 1, () => move(at, 1)),
          button("trash", `Remove level ${at + 1}`, levels.length === 1, () => { levels.splice(at, 1); render(); said.textContent = "Level removed"; list.children[Math.min(at, levels.length - 1)].querySelector<HTMLElement>("button")!.focus(); })));
    }));
    add.disabled = levels.length >= Math.min(MOST, cells ? MOST : names.length);
  };
  const add = el("button", { class: "btn sort-add", type: "button", onclick: () => {
    const used = new Set(levels.map((l) => l.column)), free = host.columns(header.checked).findIndex((_, i) => !used.has(i));
    levels.push({ column: Math.max(0, free) });
    render();
    list.lastElementChild!.querySelector<HTMLElement>("button")!.focus();
  } }, icon("plus"), "Add level");
  header.addEventListener("change", render);

  const ok = el("button", { class: "btn btn-primary", type: "submit" }, "Sort");
  const form = el("form", { class: "dialog sheet-dialog sort-dialog", onsubmit: async (e: Event) => {
    e.preventDefault();
    if (isBusy(ok)) return;
    errors.clear();
    const free = busy(ok);
    const by = levels.map((l): SortBy => ({ column: l.column, desc: !!l.desc,
      ...(l.on === "fill" || l.on === "text" ? { on: l.on, ...(l.color ? { color: l.color } : {}) } : { ...(l.list ? { list: l.list } : {}), ...(matchCase.checked ? { match_case: true } : {}) }) }));
    const problem = await host.apply(by, header.checked);
    free();
    if (problem === null) { modal.close(); host.sorted(); } else errors.show(problem);
  } }, ...dialogParts(host.title, [
    cells ? el("div", { class: "sort-options" }, el("label", { class: "side-check" }, header, "First row has column names"), el("label", { class: "side-check" }, matchCase, "Case sensitive")) : null,
    list, add, said, error,
  ], [el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Cancel"), ok], () => modal.close()));
  const errors = formErrors(form, error);
  const modal = openModal(form, () => modal.close());
  render();
  list.querySelector<HTMLElement>("button")?.focus();
}
