// The looks to choose from when cells become a table, as small pictures of one.

import type { TableStyle } from "./protocol";
import { el } from "./ui";

export type TableLook = TableStyle | "plain";
const LOOKS: [TableLook, string][] = [["plain", "Plain"], ["banded", "Banded"], ["accent", "Strong header"], ["accent_banded", "Header + bands"]];

function picture(look: TableLook): Element {
  const strong = look.startsWith("accent"), bands = look.endsWith("banded"), t = document.createElement("template");
  const cells = [0, 1, 2, 3, 4].map((r) => [4, 32, 60].map((x) => `<rect class="bar" x="${x}" y="${r * 10 + 4}" width="${r % 2 ? 14 : 19}" height="2" rx="1" opacity="${r ? 0.6 : 1}"/>`).join("")).join("");
  t.innerHTML = `<svg viewBox="0 0 88 50" aria-hidden="true"><rect class="paper" width="88" height="50"/>${bands ? '<rect class="band" y="20" width="88" height="10"/><rect class="band" y="40" width="88" height="10"/>' : ""}<rect class="${strong ? "head-strong" : "head"}" width="88" height="10"/><rect class="rule" y="9.4" width="88" height="1.2"/>${cells}</svg>`;
  return t.content.firstElementChild!;
}

/** One choice of a group: the arrow keys go from look to look. */
export function tableStyles(first: TableLook): { el: HTMLElement; value(): TableLook } {
  let now = first;
  const buttons = LOOKS.map(([look, label]) => el("button", { class: "table-style", type: "button", role: "radio", onclick: () => set(look) }, picture(look), el("span", {}, label)));
  const set = (look: TableLook) => {
    now = look;
    LOOKS.forEach(([l], i) => { buttons[i].setAttribute("aria-checked", String(l === now)); buttons[i].tabIndex = l === now ? 0 : -1; });
  };
  set(first);
  const group = el("div", { class: "field" }, el("span", { id: "table-styles-name" }, "Style"), el("div", { class: "table-styles", role: "radiogroup", "aria-labelledby": "table-styles-name", onkeydown: (e: KeyboardEvent) => {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const i = (LOOKS.findIndex(([l]) => l === now) + step + LOOKS.length) % LOOKS.length;
    set(LOOKS[i][0]);
    buttons[i].focus();
  } }, ...buttons));
  return { el: group, value: () => now };
}
