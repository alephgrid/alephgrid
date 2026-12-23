// The settings of the built-in assistant: a person's own provider key and the model. The key goes
// to this server once, over the page's own connection, and never comes back: the server says only
// that there is one, and its last four characters.

import { api } from "../api";
import { shortDay } from "../format";
import type { AssistantSettings } from "../protocol";
import { icon } from "../icons";
import { busy, confirmDialog, dialogParts, el, markInvalid, openModal, toast, toastError } from "../ui";

/** What a provider receives, in one place, so that every screen says the same. */
export const whatIsSent = (provider: string): string =>
  `When you send a message, ${provider} receives what you wrote, the sheet and cells you have selected, the names and types in the open workbook, and the cells and rows the assistant reads to answer. Nothing is sent before that.`;
export const whatSqlSends = (provider: string): string =>
  `Writes a query below, replacing what is there. Nothing runs until you press Run. Sends ${provider} your question and the tables’ names, columns, types and a few sample values.`;

export const modelName = (s: AssistantSettings, id?: string): string =>
  s.providers.flatMap((p) => p.models).find((m) => m.id === (id ?? s.key?.model))?.name ?? id ?? "";

/** Open the settings; `changed` runs after each change that was saved. With `replace` the dialog
 *  starts at the field for another key. */
export async function assistantSettings(changed: (what: "key" | "model" | "removed") => void = () => {}, o: { replace?: boolean } = {}): Promise<void> {
  let s: AssistantSettings;
  try { s = await api.assistant(); } catch (e) { toastError(e); return; }
  if (!s.on || !s.providers.length) { toast("The assistant is turned off on this server."); return; }
  const provider = s.providers.find((p) => p.id === s.key?.provider) ?? s.providers[0];
  const body = el("div", { class: "as-settings" });
  const save = el("button", { class: "btn btn-primary", type: "submit", form: "assistant-settings" }, "Save");
  const box = el("div", { class: "dialog sheet-dialog" },
    ...dialogParts("Key and model", [body], [el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Cancel"), save], () => modal.close()));
  const modal = openModal(box, () => modal.close());

  let replacing = !s.key || !!o.replace;
  const draw = () => {
    const said = el("span", {}), error = el("div", { class: "as-error", role: "alert", hidden: true }, icon("warning", 14), said);
    const refuse = (why: string, field?: HTMLElement) => { said.textContent = why; error.hidden = !why; if (field) markInvalid(field, why ? error : false); };
    const key = el("input", { type: "password", id: "assistant-key", name: "assistant-key", autocomplete: "off", spellcheck: "false", required: replacing, "aria-describedby": "assistant-key-hint", oninput: () => { refuse("", key); save.disabled = !key.value.trim(); } });
    const now = s.key?.model ?? provider.models[0].id;
    const models = provider.models.map((m) => el("label", { class: "agent-choice" },
      el("input", { type: "radio", name: "assistant-model", value: m.id, checked: m.id === now }),
      el("span", {}, m.name), el("span", { class: "agent-quiet" }, m.about)));
    const form: HTMLFormElement = el("form", { id: "assistant-settings", class: "as-form", autocomplete: "off", onsubmit: async (e: Event) => {
      e.preventDefault();
      const model = form.querySelector<HTMLInputElement>("input[name=assistant-model]:checked")!.value;
      const typed = replacing ? key.value.trim() : "";
      if (replacing && !typed) { refuse("Enter your key.", key); return; }
      const done = busy(save);
      refuse("");
      let why = "";
      try {
        if (typed) await api.setAssistantKey(provider.id, typed, model); else await api.setAssistantModel(model);
        modal.close();
        toast(typed ? "Key saved" : "Model saved", "success");
        changed(typed ? "key" : "model");
      } catch (err) {
        const m = (err as Error).message;
        why = `${m.charAt(0).toUpperCase()}${m.slice(1)}${/[.!?]$/.test(m) ? "" : "."}`;
      } finally { done(); key.value = typed; }
      if (why) refuse(why, typed ? key : undefined);
    } },
    replacing
      ? el("div", { class: "field" }, el("label", { for: "assistant-key" }, el("span", {}, `${provider.name} API key`)), key, error,
        el("small", { id: "assistant-key-hint" }, `Make one at ${provider.key_page}. You pay ${provider.name} for what the assistant uses. The key is stored encrypted on this server and never shown again.`))
      : el("div", { class: "as-key" }, el("div", {}, el("b", {}, `${provider.name} API key`), el("span", { class: "agent-quiet" }, `Key ending in ${s.key!.last4}, added ${shortDay(s.key!.created_at)}`)),
        el("button", { class: "btn btn-small", type: "button", onclick: () => { replacing = true; draw(); } }, "Replace…"),
        el("button", { class: "btn btn-small", type: "button", onclick: () => void remove() }, "Remove")),
    replacing ? null : error,
    el("fieldset", { class: "agent-set as-models" }, el("legend", {}, "Model"), ...models),
    el("p", { class: "agent-quiet as-sent" }, whatIsSent(provider.name)));
    body.replaceChildren(form);
    save.disabled = replacing;
    if (replacing) key.focus();
  };
  const remove = async () => {
    if (!await confirmDialog("Remove your key?", "The assistant stops, and its chats end. What it changed in your workbooks stays.", "Remove key")) return;
    try {
      s = await api.removeAssistantKey(provider.id);
      modal.close();
      toast("Key removed", "success");
      changed("removed");
    } catch (e) { toastError(e, body); }
  };
  draw();
}
