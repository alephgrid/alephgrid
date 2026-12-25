// Named versions of a workbook: a full copy under a name, opened read-only in a tab of its own,
// restored as one step that undo takes back.
import { http, seg } from "./api";
import { bytes, shortStamp } from "./format";
import type { KeptCopy, Versions } from "./protocol";
import { confirmDialog, el, formDialog, panelDialog, refusal, toast, wrong } from "./ui";

const base = (id: string) => `/api/workbooks/${seg(id)}/versions`;

/** Save the workbook as it is now under a name. */
export async function saveVersion(workbook: string): Promise<boolean> {
  const v = await formDialog("Save a version", [
    { name: "name", label: "Name", placeholder: "Before the new prices" },
    { name: "note", label: "Note (optional)", placeholder: "What changed, or why you keep it" },
  ], "Save version", (x) => (x.name.trim() ? refusal(() => http("POST", base(workbook), { name: x.name, note: x.note ?? "" })) : wrong("name", "Give the version a name.")), { parts: [] });
  if (v) toast(`Version “${v.name.trim()}” saved`, "success");
  return !!v;
}

/** Restore the version `id` of `workbook`, once the person said so. */
export function restoreVersion(workbook: string, id: string, name: string): Promise<boolean> {
  return confirmDialog(`Restore “${name}”?`, "This replaces all sheets and tables, for everyone. Comments, saved queries, locks and history stay. You can undo it until the next change.", "Restore this version",
    () => http("POST", `${base(workbook)}/${seg(id)}/restore`), "primary");
}

/** The versions of a workbook; `restored` is told the name of the one that was restored. */
export function versionsDialog(workbook: string, canEdit: boolean, restored: (name: string) => void): void {
  panelDialog("Versions", async function render(body: HTMLElement, close: () => void): Promise<void> {
    const list = await http<Versions>("GET", base(workbook));
    const save = el("button", { class: "btn btn-primary", type: "button", disabled: !canEdit || list.versions.length >= list.most, onclick: async () => { if (await saveVersion(workbook)) await render(body, close); } }, "Save a version…");
    const row = (v: KeptCopy) => el("li", { class: "version-row" },
      el("div", { class: "version-what" }, el("strong", {}, v.name), v.note ? el("span", {}, v.note) : null,
        el("span", { class: "muted" }, `${v.by === "local" ? "You" : v.by_name ?? "Someone else"}, ${shortStamp(v.at * 1000)}, ${bytes(v.size_bytes)}`)),
      el("div", { class: "version-actions" },
        el("a", { class: "btn btn-small", href: `/w/${seg(v.id)}`, target: "_blank", rel: "noopener", "aria-label": `Open ${v.name} in a new tab` }, "Open"),
        canEdit ? el("button", { class: "btn btn-small", type: "button", "aria-label": `Restore ${v.name}`, onclick: async () => {
          if (await restoreVersion(workbook, v.id, v.name)) { close(); restored(v.name); }
        } }, "Restore…") : null,
        canEdit && v.yours ? el("button", { class: "btn btn-small", type: "button", "aria-label": `Delete ${v.name}`, onclick: async () => {
          if (await confirmDialog(`Delete “${v.name}”?`, "The version is deleted for good. The workbook itself does not change.", "Delete", () => http("DELETE", `${base(workbook)}/${seg(v.id)}`))) await render(body, close);
        } }, "Delete") : null));
    body.replaceChildren(
      el("div", { class: "version-head" }, el("p", { class: "muted" }, `${list.versions.length} of ${list.most} versions. A new one takes about ${bytes(list.next_bytes)}.`), save),
      list.versions.length ? el("ul", { class: "version-list", "aria-label": "Saved versions" }, ...list.versions.map(row)) : el("p", {}, "No versions yet. Save one before a large change."));
  }, { lede: "Saved copies you can return to.", sheet: true });
}
