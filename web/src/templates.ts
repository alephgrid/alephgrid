// New from template: the built-in ones, and those a person saved.
import { http, seg } from "./api";
import { bytes, shortStamp } from "./format";
import type { Templates, WorkbookMeta } from "./protocol";
import { busy, confirmDialog, el, formDialog, panelDialog, refusal, toast, toastError, isBusy, wrong } from "./ui";

export function templatesDialog(open: (id: string) => void, space: string | null = null): void {
  panelDialog("New from template", async function render(body: HTMLElement, close: () => void): Promise<void> {
    const list = await http<Templates>("GET", "/api/templates");
    const use = async (id: string, button: HTMLButtonElement) => {
      if (isBusy(button)) return;
      const free = busy(button);
      try {
        const made = await http<WorkbookMeta>("POST", `/api/templates/${seg(id)}`, { space });
        close();
        open(made.id);
      } catch (e) { free(); toastError(e, body); }
    };
    const card = (id: string, name: string, about: string): HTMLElement => {
      const b: HTMLButtonElement = el("button", { class: "template-card", type: "button", onclick: () => void use(id, b) }, el("strong", {}, name), el("span", {}, about));
      return b;
    };
    body.replaceChildren(
      el("h3", {}, "Built in"),
      el("div", { class: "template-grid", role: "group", "aria-label": "Built-in templates" }, ...list.built_in.map((t) => card(t.id, t.name, t.about))),
      el("h3", {}, "Your templates"),
      list.own.length ? el("ul", { class: "template-own", "aria-label": "Your templates" }, ...list.own.map((t) => el("li", {},
        card(t.id, t.name, [t.note, `Saved ${shortStamp(t.at * 1000)}, ${bytes(t.size_bytes)}`].filter(Boolean).join(" · ")),
        el("button", { class: "btn btn-small", type: "button", "aria-label": `Delete template ${t.name}`, onclick: async () => {
          if (await confirmDialog(`Delete the template “${t.name}”?`, "Workbooks made from it stay.", "Delete", () => http("DELETE", `/api/templates/${seg(t.id)}`))) await render(body, close);
        } }, "Delete"))))
        : el("p", { class: "muted" }, "None yet. In a workbook, choose File, Save as template. Only you see your templates."));
  }, { sheet: true });
}

export async function saveTemplate(workbook: string, name: string): Promise<void> {
  const v = await formDialog("Save workbook template", [
    { name: "name", label: "Name", value: name },
    { name: "note", label: "Description (optional)" },
  ], "Save template", (x) => (x.name.trim() ? refusal(() => http("POST", `/api/workbooks/${seg(workbook)}/template`, { name: x.name, note: x.note ?? "" })) : wrong("name", "Give the template a name.")),
  { parts: [el("p", {}, "Saves a copy with its current data. Only you can use it.")] });
  if (v) toast(`Workbook template “${v.name.trim()}” saved`, "success");
}
