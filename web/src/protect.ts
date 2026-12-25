// Protection of a sheet and of the workbook's sheets. The server holds all of it for everyone,
// by role; these dialogs only set it. The password is for files that go to other spreadsheets.
import type { Rpc } from "./api";
import type { CellArea, EditableCells, Person, SheetAllowed, SheetInfo, SheetLocks } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { areaText, NOT_LOCKED, readArea } from "./shell/rulespanel";
import { busy, confirmDialog, dialogParts, el, FieldError, formDialog, formErrors, isBusy, openModal, refusal, toast, toastError, withPick } from "./ui";

export interface ProtectHost {
  rpc: Rpc;
  sheet(): SheetInfo | null;
  area(): CellArea;
  owner(): boolean;
  /** Whether several people can have this workbook: a server for one person offers no names. */
  shared(): boolean;
  locks(sheet: number): SheetLocks | undefined;
  /** Pick cells of the sheet for the field `label`. */
  pick(label: string): (now: string) => Promise<string | null>;
  /** Locks changed: read them again. */
  changed(): Promise<void>;
}

const CHOICES: [keyof SheetAllowed, string][] = [
  ["select_locked", "Select locked cells"], ["select_open", "Select unlocked cells"],
  ["format_rows", "Format rows"], ["format_columns", "Format columns"],
  ["insert_rows", "Insert rows"], ["insert_columns", "Insert columns"],
  ["delete_rows", "Delete rows"], ["delete_columns", "Delete columns"],
  ["sort", "Sort"], ["filter", "Filter"],
  ["format_cells", "Format cells"], ["objects", "Edit charts, pictures, shapes and notes"],
];

/** What a newly protected sheet allows. */
const FIRST: SheetAllowed = {
  select_locked: true, select_open: true, format_cells: false, format_columns: false, format_rows: false, insert_columns: false,
  insert_rows: false, delete_columns: false, delete_rows: false, sort: false, filter: false, objects: false,
};

export const NOT_A_BOUNDARY = "Used when the exported file is opened in another program. An editor here can also unprotect the sheet with it. It is not strong security: whoever has the file can remove it.";

const check = (label: string, on: boolean) => {
  const box = el("input", { type: "checkbox" });
  box.checked = on;
  return { box, node: el("label", { class: "side-check" }, box, el("span", {}, label)) };
};

const same = (a: CellArea, b: CellArea) => areaText(a) === areaText(b);
const meet = (a: CellArea, b: CellArea) => a.row < b.row + b.rows && b.row < a.row + a.rows && a.column < b.column + b.columns && b.column < a.column + a.columns;
/** Whether some of these cells are kept for people who are named. */
export const reserved = (locks: SheetLocks, area: CellArea) => !!locks.editable?.some((e) => meet(e.area, area));

/** The cells a person wrote: one range, or several with commas between them. */
function readAreas(field: HTMLInputElement): CellArea[] {
  const parts = field.value.split(/[,;]/).map((x) => x.trim()).filter(Boolean), areas = parts.map(readArea);
  if (!parts.length || areas.includes(null)) throw new FieldError(field, "Enter cells of this sheet, as in B4:B9.");
  return areas as CellArea[];
}

/** Protect the open sheet, or change what its protection allows. Owners only. */
export async function protectDialog(host: ProtectHost): Promise<void> {
  const sheet = host.sheet();
  if (!sheet) return;
  if (!host.owner()) { toast("Only an owner of the workbook can protect a sheet."); return; }
  const now: SheetLocks = host.locks(sheet.index) ?? NOT_LOCKED;
  const people: Person[] = host.shared() ? await host.rpc.call("comment_people").catch(() => []) : [];
  const where = areaText(host.area());
  const allow = now.sheet ? { ...FIRST, ...now.allow } : FIRST;
  const boxes = CHOICES.map(([key, label]) => ({ key, ...check(label, !!allow[key]) }));
  let open = [...(now.open ?? [])], hidden = [...(now.hidden ?? [])], editable: EditableCells[] = structuredClone(now.editable ?? []), forget = false;
  const error = el("p", { class: "dialog-error", role: "alert" });

  const line = (text: string, what: string, remove: () => void) => el("li", {}, el("span", { class: "mono" }, text), el("span", { class: "muted" }, what),
    el("button", { class: "btn btn-small", type: "button", "aria-label": `Remove ${text}`, onclick: remove }, "Remove"));
  /** A field for cells with its button. It starts empty, so that what is listed or written is what
   *  counts; the button takes the selected cells while it is empty. What was written or picked
   *  counts with the main button too, and a line says so. */
  const range = (label: string, button: string | null, counts: string, add: (areas: CellArea[]) => void) => {
    let touched = false;
    const field = el("input", { class: "mono", type: "text", autocomplete: "off", spellcheck: "false", placeholder: where });
    const go = el("button", { class: "btn", type: "button", onclick: () => press() }, button ?? ""), says = el("small", { class: "protect-counts", role: "status", hidden: true });
    const sync = () => {
      const text = field.value.trim(), parts = text.split(/[,;]/).map((x) => x.trim()).filter(Boolean), cells = !!parts.length && parts.every(readArea);
      if (!button) go.textContent = cells ? `Add ${text.toUpperCase()}` : text ? "Add range" : `Add ${where}`;
      says.hidden = !cells;
      says.textContent = cells ? `${text.toUpperCase()} ${counts}` : "";
    };
    field.addEventListener("input", () => { touched = !!field.value.trim(); sync(); });
    const take = () => { if (!field.value.trim()) field.value = where; add(readAreas(field)); field.value = ""; touched = false; sync(); };
    sync();
    const press = () => { errors.clear(); try { take(); } catch (e) { errors.show(e); } };
    field.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); press(); } });
    return { field, touch: () => { touched = true; }, flush: () => { if (touched) take(); }, node: el("div", { class: "protect-range" },
      el("label", { class: "field" }, el("span", {}, "Range"), withPick(field, host.pick(label))), go, says) };
  };

  // Cells that stay open: to everyone who can edit, or to some people.
  const who = selectBox({ "aria-label": "Who can edit them" }, el("option", { value: "all" }, "Everyone who can edit, agents too"), el("option", { value: "some" }, "Only some people"));
  const some = people.map((p) => ({ id: p.id.replace(/^user:/, ""), ...check(p.me ? `${p.name} (you)` : p.name, false) }));
  const persons = el("fieldset", { class: "protect-people", hidden: true }, el("legend", {}, "People"), ...some.map((s) => s.node));
  const openList = el("div", { class: "protect-part" });
  const cells = range("Cells people can still edit", null, "will stay open for typing.", (areas) => {
    const chosen = some.filter((s) => s.box.checked).map((s) => s.id), only = who.value === "some";
    if (only && !chosen.length) throw new FieldError(some[0].box, "Choose who can edit these cells.");
    const others = <T,>(list: T[], area: (x: T) => CellArea) => list.filter((x) => !areas.some((a) => same(a, area(x))));
    // A cell is open to all whom any of its ranges names: a part of a range cannot be kept for fewer.
    const people = (e: EditableCells) => [...(e.roles ?? []), ...[...(e.people ?? [])].sort()].join();
    const kept = [...(only ? others(open, (a) => a).map((area) => ({ area, who: "everyone who can edit, and their agents" })) : []),
      ...others(editable, (e) => e.area).filter((e) => !only || people(e) !== [...chosen].sort().join()).map((e) => ({ area: e.area, who: names(e) }))];
    for (const area of areas) {
      const other = kept.find((k) => meet(k.area, area));
      if (other) throw new FieldError(cells.field, `${areaText(area)} overlaps ${areaText(other.area)}, which is open to ${other.who}. Remove ${areaText(other.area)} first, or enter other cells.`);
    }
    open = [...others(open, (a) => a), ...(only ? [] : areas)];
    editable = [...others(editable, (e) => e.area), ...(only ? areas.map((area) => ({ area, people: chosen, roles: [] })) : [])];
    for (const s of some) s.box.checked = false;
    drawOpen();
  });
  who.addEventListener("change", () => { persons.hidden = who.value !== "some"; });
  // A person who was ticked is meant, also when only the main button is pressed.
  persons.addEventListener("change", () => cells.touch());
  const names = (e: EditableCells) => [...(e.roles?.length ? ["Editors"] : []), ...(e.people ?? []).map((id) => people.find((p) => p.id === `user:${id}`)?.name ?? "Someone else")].join(", ");
  const drawOpen = () => {
    const rows = [...open.map((a, i) => line(areaText(a), "Everyone who can edit, agents too", () => { open = open.filter((_, j) => j !== i); drawOpen(); })),
      ...editable.map((e, i) => line(areaText(e.area), names(e), () => { editable = editable.filter((_, j) => j !== i); drawOpen(); }))];
    openList.replaceChildren(...(rows.length ? [el("ul", { class: "protect-list", "aria-label": "Cells people can still edit" }, ...rows)] : []));
  };
  drawOpen();

  /** A part that opens; its line says what is set. */
  const fold = (title: string, state: () => string, ...body: HTMLElement[]) => {
    const says = el("span", { class: "muted" }, state());
    const node = el("details", { class: "protect-fold" }, el("summary", {}, el("span", {}, title), says), ...body);
    // What it opens may lie under the buttons.
    node.addEventListener("toggle", () => { if (node.open) node.scrollIntoView({ block: "nearest" }); });
    return { node, sync: () => { says.textContent = state(); } };
  };
  const hiddenList = el("div", { class: "protect-part" });
  const formulas = range("Cells with hidden formulas", "Hide formulas", "will have hidden formulas too.", (areas) => { hidden = [...hidden.filter((h) => !areas.some((a) => same(a, h))), ...areas]; drawHidden(); });
  const hiding = fold("Hidden formulas", () => (hidden.length ? `${hidden.length} ${hidden.length === 1 ? "range" : "ranges"}` : "None"),
    el("p", {}, "Viewers and their agents see the value, not the formula. People who can edit still see it."), hiddenList, formulas.node);
  const drawHidden = () => {
    hiddenList.replaceChildren(...(hidden.length ? [el("ul", { class: "protect-list", "aria-label": "Cells with hidden formulas" }, ...hidden.map((a, i) => line(areaText(a), "Formula hidden", () => { hidden = hidden.filter((_, j) => j !== i); drawHidden(); })))] : []));
    hiding.sync();
  };
  drawHidden();

  const password = el("input", { type: "password", autocomplete: "new-password", maxlength: "255", placeholder: now.has_password ? "Unchanged" : "None" });
  const again = el("input", { type: "password", autocomplete: "new-password", maxlength: "255" });
  const dropPassword = check("Remove the password it has", false);
  dropPassword.box.addEventListener("change", () => { forget = dropPassword.box.checked; password.disabled = again.disabled = forget; });
  const secret = fold("Password for files", () => (now.has_password ? "Set" : "None"), el("p", {}, NOT_A_BOUNDARY),
    el("div", { class: "dialog-columns" }, el("label", { class: "field" }, el("span", {}, "Password"), password), el("label", { class: "field" }, el("span", {}, "Password again"), again)),
    ...(now.has_password ? [dropPassword.node] : []));

  const close = () => modal.close();
  const go = el("button", { class: "btn btn-primary", type: "submit" }, now.sheet ? "Save" : "Protect sheet");
  const form = el("form", { class: "dialog sheet-dialog protect-dialog", onsubmit: async (e: Event) => {
    e.preventDefault();
    if (isBusy(go)) return;
    errors.clear();
    try { cells.flush(); } catch (x) { errors.show(x); return; }
    try { formulas.flush(); } catch (x) { hiding.node.open = true; errors.show(x); return; }
    if (!forget && password.value !== again.value) { secret.node.open = true; errors.show("The passwords do not match.", again); return; }
    const locks: SheetLocks = { ...now, sheet: true, allow: Object.fromEntries(boxes.map((b) => [b.key, b.box.checked])) as unknown as SheetAllowed, open, hidden, editable, has_password: !forget && !!now.has_password };
    const free = busy(go);
    const why = await refusal(() => host.rpc.call("set_sheet_locks", { sheet: sheet.index, locks, ...(!forget && password.value ? { password: password.value } : {}) }));
    free();
    if (why) { errors.show(why); return; }
    close();
    await host.changed();
    const still = [...open, ...editable.map((x) => x.area)].map(areaText);
    toast(`${sheet.name} is protected. ${still.length > 3 ? `${still.length} ranges can still be edited.` : still.length ? `${still.join(", ")} can still be edited.` : "No cell can be changed."}`, "success", 6000);
  } }, ...dialogParts(`Protect “${sheet.name}”`, [
    el("p", {}, "Nobody can change its cells, including you and agents. An owner can unprotect the sheet, and an editor who has its password."),
    el("section", { class: "protect-section" }, el("h3", {}, "Cells people can still edit"),
      el("p", {}, "Add the cells to leave open for typing. Everything else on the sheet is locked."),
      openList, cells.node, ...(some.length ? [el("div", { class: "field" }, el("span", {}, "Who can edit them"), who), persons] : [])),
    el("fieldset", { class: "protect-allow" }, el("legend", {}, "People can still"), ...boxes.map((b) => b.node)),
    el("div", { class: "protect-folds" }, hiding.node, secret.node),
    error,
  ], [
    now.sheet ? el("button", { class: "btn protect-off", type: "button", onclick: () => { close(); void unprotectSheet(host); } }, "Unprotect sheet") : null,
    el("button", { class: "btn", type: "button", onclick: close }, "Cancel"), go,
  ], close));
  const errors = formErrors(form, error);
  const modal = openModal(form, close);
  cells.field.focus({ preventScroll: true });
}

/** Leave cells of a protected sheet open; the rest stays locked. Owners only. */
export async function allowEditing(host: ProtectHost, area: CellArea): Promise<void> {
  const sheet = host.sheet(), now = sheet && host.locks(sheet.index);
  if (!sheet || !now?.sheet) return;
  const put = (locks: SheetLocks) => host.rpc.call("set_sheet_locks", { sheet: sheet.index, locks }).then(() => host.changed());
  const wider = reserved(now, area);
  if (wider && !await confirmDialog(`Allow editing ${areaText(area)}?`, `${areaText(area)} was kept for some people. Everyone who can edit this workbook, and their agents, will be able to change it.`, "Allow editing", undefined, "primary")) return;
  try {
    await put({ ...now, open: [...(now.open ?? []).filter((a) => !same(a, area)), area] });
    toast(`${areaText(area)} can be edited${wider ? " by everyone who can edit, and their agents" : ""}. The rest of ${sheet.name} stays protected.`, "success", 6000, { label: "Lock again", run: () => void put(now).catch(toastError) });
  } catch (e) { toastError(e); }
}

/** Take the protection off: an owner at once, an editor with the password. */
export async function unprotectSheet(host: ProtectHost): Promise<void> {
  const sheet = host.sheet(), now = sheet && host.locks(sheet.index);
  if (!sheet || !now?.sheet) { toast("This sheet is not protected."); return; }
  try {
    if (host.owner()) await host.rpc.call("unprotect_sheet", { sheet: sheet.index });
    else if (!now.has_password) { toast("Ask an owner of the workbook to unprotect this sheet."); return; }
    else if (!await formDialog(`Unprotect “${sheet.name}”`, [{ name: "password", label: "Password of the sheet", type: "password" }], "Unprotect sheet",
      (v) => refusal(() => host.rpc.call("unprotect_sheet", { sheet: sheet.index, password: v.password })), { parts: [] })) return;
    await host.changed();
    // A password goes with the protection: only an owner can set both again.
    toast(`${sheet.name} is no longer protected.`, "success", 6000, host.owner() ? { label: "Protect again", run: () => {
      void host.rpc.call("set_sheet_locks", { sheet: sheet.index, locks: { ...now, has_password: false } }).then(() => host.changed())
        .then(() => toast(now.has_password ? `${sheet.name} is protected again, without its password.` : `${sheet.name} is protected again.`, "success"), toastError);
    } } : undefined);
  } catch (e) { toastError(e); }
}

/** Protect the workbook's sheets, or take that off. */
export async function protectWorkbook(host: ProtectHost): Promise<void> {
  try {
    const on = await host.rpc.call("workbook_structure");
    if (!host.owner()) { toast(on ? "The sheets of this workbook are protected. Ask an owner to change that." : "Only an owner of the workbook can protect its sheets."); return; }
    const said = on ? "Its sheets can be added, deleted, renamed, moved, hidden and shown again." : "Nobody can add, delete, rename, move, hide or show a sheet while this is on, owners and agents included. Cells can still be changed.";
    const v = await formDialog(on ? "Unprotect workbook" : "Protect workbook", [], on ? "Unprotect workbook" : "Protect workbook",
      () => refusal(() => host.rpc.call("set_workbook_structure", { on: !on })), { parts: [el("p", {}, said)] });
    if (v) toast(on ? "Sheets can be added, moved and deleted again" : "Sheets can no longer be added, moved or deleted", "success");
  } catch (e) { toastError(e); }
}
