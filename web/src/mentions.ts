// People in comments: who a comment may name, and the list that opens after "@". The server
// says who they are, and names nobody the person who asks may not see. On a server for one
// person the list is empty and "@name" is plain text.
import type { Rpc } from "./api";
import type { Person } from "./protocol";
import { busy, dialogParts, el, formErrors, isBusy, openModal, refusal } from "./ui";

type TextField = HTMLInputElement | HTMLTextAreaElement;

export async function loadPeople(rpc: Rpc): Promise<Person[]> {
  try { return await rpc.call("comment_people"); } catch { return []; }
}

/** A comment's author or assignee in words. */
export function personName(id: string, people: Person[]): string {
  const p = people.find((x) => x.id === id);
  return p ? (p.me ? "You" : p.name) : id === "local" ? "You" : id.startsWith("user:") ? "Someone else" : id;
}

let lists = 0;

/** Offer people after "@" in a field. `ids` gives those its text names now. */
export function mentionField(field: TextField, people: Person[]): { ids: () => string[] } {
  /** Picked from the list: tells apart two people with one name. */
  const picked = new Map<string, string>();
  const ids = () => {
    const out = new Set<string>();
    let text = field.value;
    // The longest name first, so that "@Ann Lee" is not read as "@Ann".
    for (const name of [...new Set(people.map((p) => p.name))].sort((a, b) => b.length - a.length)) {
      if (!text.includes(`@${name}`)) continue;
      text = text.split(`@${name}`).join(" ");
      const same = people.filter((p) => p.name === name), id = picked.get(name) ?? (same.length === 1 ? same[0].id : undefined);
      if (id) out.add(id);
    }
    return [...out];
  };
  if (!people.length) return { ids };
  const box = el("ul", { class: "menu mention-list", role: "listbox", id: `mention-list-${++lists}`, "aria-label": "People", hidden: true });
  let shown: Person[] = [], at = 0, from = -1;
  for (const [k, v] of Object.entries({ role: "combobox", "aria-autocomplete": "list", "aria-expanded": "false", "aria-controls": box.id })) field.setAttribute(k, v);
  const close = () => { box.hidden = true; box.remove(); field.setAttribute("aria-expanded", "false"); field.removeAttribute("aria-activedescendant"); };
  const pick = (p: Person) => {
    field.setRangeText(`@${p.name} `, from, field.selectionStart ?? field.value.length, "end");
    picked.set(p.name, p.id);
    close();
    field.focus();
  };
  const draw = () => {
    box.replaceChildren(...shown.map((p, i) => el("li", { class: "menu-item", role: "option", id: `${box.id}-${i}`, "aria-selected": String(i === at),
      onpointerdown: (e: Event) => { e.preventDefault(); pick(p); } }, el("span", {}, p.name), p.me ? el("span", { class: "menu-hint" }, "You") : null)));
    field.setAttribute("aria-activedescendant", `${box.id}-${at}`);
  };
  const open = () => {
    const caret = field.selectionStart ?? 0, typed = /(?:^|[\s(])@([^@\n]{0,40})$/.exec(field.value.slice(0, caret));
    const q = typed?.[1].toLowerCase() ?? "";
    shown = typed ? people.filter((p) => p.name.toLowerCase().split(/\s+/).some((w) => w.startsWith(q)) || p.name.toLowerCase().startsWith(q)).slice(0, 8) : [];
    if (!shown.length) { close(); return; }
    from = caret - typed![1].length - 1;
    at = 0;
    draw();
    if (!box.isConnected) document.body.append(box);
    box.hidden = false;
    const r = field.getBoundingClientRect(), tall = box.offsetHeight;
    Object.assign(box.style, { left: `${Math.max(8, Math.min(r.left, innerWidth - box.offsetWidth - 8))}px`, top: `${r.bottom + 4 + tall > innerHeight ? r.top - tall - 4 : r.bottom + 4}px` });
    field.setAttribute("aria-expanded", "true");
  };
  field.addEventListener("input", open);
  field.addEventListener("blur", close);
  // Before the field's own keys: Enter picks a person, and does not send the comment.
  field.addEventListener("keydown", ((e: KeyboardEvent) => {
    if (box.hidden || !box.isConnected) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") { at = (at + (e.key === "ArrowDown" ? 1 : shown.length - 1)) % shown.length; draw(); }
    else if (e.key === "Enter" || e.key === "Tab") pick(shown[at]);
    else if (e.key === "Escape") close();
    else return;
    e.preventDefault(); e.stopImmediatePropagation();
  }) as EventListener, { capture: true });
  return { ids };
}

/** A comment's text with the names of people set apart. */
export function commentText(text: string, named: string[], people: Person[]): (Node | string)[] {
  const names = people.filter((p) => named.includes(p.id)).map((p) => `@${p.name}`).sort((a, b) => b.length - a.length);
  if (!names.length) return [text];
  const cut = new RegExp(`(${names.map((n) => n.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|")})`);
  return text.split(cut).filter(Boolean).map((t) => (names.includes(t) ? el("strong", { class: "mention" }, t) : t));
}

/** Write a new comment. `send` stores it; its refusal stays in the dialog. */
export function commentDialog(title: string, people: Person[], send: (text: string, mentions: string[]) => Promise<unknown>): Promise<boolean> {
  return new Promise((resolve) => {
    const done = (v: boolean) => { modal.close(); resolve(v); };
    const text = el("textarea", { name: "text", rows: "5" }), error = el("p", { class: "dialog-error", role: "alert" });
    const go = el("button", { class: "btn btn-primary", type: "submit" }, "Comment");
    const form = el("form", { class: "dialog sheet-dialog", onsubmit: async (e: Event) => {
      e.preventDefault();
      if (!text.value.trim()) { errors.show("Write a comment.", text); return; }
      if (isBusy(go)) return;
      errors.clear();
      const free = busy(go);
      const why = await refusal(() => send(text.value, names.ids()));
      free();
      if (why) errors.show(why, text); else done(true);
    } }, ...dialogParts(title, [el("label", { class: "field" }, el("span", {}, "Comment"), text, people.length ? el("small", {}, "Type @ to name someone who can open this workbook. They see it on their home page, under Mentions.") : null), error],
      [el("button", { class: "btn", type: "button", onclick: () => done(false) }, "Cancel"), go], () => done(false)));
    const names = mentionField(text, people);
    text.addEventListener("keydown", (e) => { if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); form.requestSubmit(); } });
    const errors = formErrors(form, error);
    const modal = openModal(form, () => done(false));
    text.focus();
  });
}
