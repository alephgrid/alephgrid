// Share by link: an owner makes a link that opens this one workbook for whoever has it.
import { card } from "./account";
import { withStepUp } from "./agents";
import { http, HttpError, seg } from "./api";
import { shortStamp } from "./format";
import type { ShareLink } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { busy, el, toast, toastError } from "./ui";

const WHAT: Record<string, string> = { viewer: "Can view", commenter: "Can view and comment", editor: "Can edit" };
const DAYS: [number, string][] = [[1, "1 day"], [7, "7 days"], [30, "30 days"], [90, "90 days"]];
const base = (id: string) => `/api/workbooks/${seg(id)}/links`;

/** The part of the Share dialog about links; for owners on a server with accounts. */
export function linksPart(workbook: string): HTMLElement {
  const box = el("section", { class: "share-links", "aria-label": "Share by link" });
  const list = el("div", {});
  const role = selectBox({ "aria-label": "What the link allows" }, ...Object.entries(WHAT).map(([v, l]) => el("option", { value: v }, l)));
  const days = selectBox({ "aria-label": "How long the link works" }, ...DAYS.map(([v, l]) => el("option", { value: String(v) }, l)));
  days.value = "7";
  const made = el("div", { class: "share-link", hidden: true });
  const draw = async () => {
    const links = await http<ShareLink[]>("GET", base(workbook));
    list.replaceChildren(links.length ? el("ul", { class: "share-members", "aria-label": "Links" }, ...links.map((l) => el("li", {},
      el("span", { class: "share-line" }, el("strong", {}, WHAT[l.role] ?? l.role), el("span", { class: "muted" }, `${l.works ? `Ends ${shortStamp(l.expires_at)}` : "Does not work now"}. ${l.opens ? `Opened ${l.opens} ${l.opens === 1 ? "time" : "times"}` : "Not opened yet"}.`)),
      el("button", { class: "btn btn-small", type: "button", "aria-label": `Turn off the link that ${(WHAT[l.role] ?? l.role).toLowerCase()}`, onclick: async () => {
        try { await http("DELETE", `${base(workbook)}/${seg(l.id)}`); made.hidden = true; toast("Link turned off", "success"); await draw(); } catch (e) { toastError(e, box); }
      } }, "Turn off link")))) : el("p", { class: "muted" }, "No active links."));
  };
  const create = el("button", { class: "btn", type: "button", onclick: async () => {
    const free = busy(create);
    try {
      const l = await withStepUp(() => http<{ path: string }>("POST", base(workbook), { role: role.value, days: Number(days.value) }));
      const text = `${location.origin}${l.path}`;
      const field = el("input", { readonly: true, class: "mono", value: text, "aria-label": "New link" });
      made.replaceChildren(field, el("button", { class: "btn", type: "button", onclick: async () => {
        try { await navigator.clipboard.writeText(text); toast("Link copied"); } catch { field.select(); }
      } }, "Copy"));
      made.hidden = false;
      field.select();
      await draw();
    } catch (e) { toastError(e, box); }
    free();
  } }, "Create link");
  box.append(el("h3", {}, "Link for anyone"),
    el("p", { class: "muted" }, "Anyone with the link can open this workbook, no account needed. Copy the link now: it is shown only once."),
    el("div", { class: "share-new" }, role, days, create), made, list);
  void draw().catch((e) => toastError(e, box));
  return box;
}

const KEY = "alephgrid.links";

/** Whether this browser opened the workbook by a link: it may then ask for nothing but the workbook. */
export function byLink(workbook: string): boolean {
  try { return (JSON.parse(sessionStorage.getItem(KEY) ?? "[]") as string[]).includes(workbook); } catch { return false; }
}

/** `/share#<workbook>/<link>`: trade the link for access, then open the workbook. */
export async function openLink(host: HTMLElement, go: (path: string) => void): Promise<void> {
  const [workbook, link] = location.hash.slice(1).split("/");
  history.replaceState(null, "", "/share");
  try {
    if (!workbook || !link) throw new HttpError(404, "This link is not complete. Ask for it again.");
    await http("POST", `/api/workbooks/${seg(workbook)}/links/open`, { link });
    try { sessionStorage.setItem(KEY, JSON.stringify([...new Set([...JSON.parse(sessionStorage.getItem(KEY) ?? "[]") as string[], workbook])])); } catch { /* storage refused: the page asks for more than it may */ }
    go(`/w/${seg(workbook)}`);
  } catch (e) {
    document.title = "Link · Alephgrid";
    const over = e instanceof HttpError && e.status === 404;
    host.replaceChildren(card(over ? "This link no longer works" : "The link did not open", el("p", { role: "alert" }, over ? "It has expired or was turned off. Ask the person who sent it for a new one." : (e as Error).message),
      el("a", { class: "btn", href: "/" }, "Go to Alephgrid")));
  }
}
