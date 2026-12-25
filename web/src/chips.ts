// The colours of a dropdown's chips. The engine keeps their names (sheetrules.rs, CHIP_COLORS);
// the tones are here, each with text that reads on it (over 7:1). The text is always shown, so
// nothing is told by colour alone.
import type { SheetValidation } from "./protocol";
import { el } from "./ui";

export interface Chip { text: string; fill: string; ink: string }

/** Name, words for it, then fill and ink on the light page and on the dark one. */
export const CHIP_TONES: [string, string, [string, string], [string, string]][] = [
  ["gray", "Gray", ["#E3E6EA", "#2F353B"], ["#3A4047", "#E9EBEE"]],
  ["green", "Green", ["#CFEBDD", "#064A34"], ["#134A35", "#C6F0DB"]],
  ["teal", "Teal", ["#CDEBF0", "#094754"], ["#114853", "#C3EBF2"]],
  ["red", "Red", ["#F9D9D5", "#7A1F17"], ["#5E2720", "#FAD5D0"]],
  ["pink", "Pink", ["#F7D6E4", "#7A1240"], ["#5A233D", "#F8D2E1"]],
  ["olive", "Olive", ["#E6E8BF", "#43470E"], ["#43461C", "#E7EAB8"]],
  ["brown", "Brown", ["#EADBCF", "#5C3619"], ["#4B3526", "#F0DACA"]],
  ["slate", "Slate", ["#D3DAE3", "#2C3B50"], ["#303E51", "#D3DEEC"]],
];

/** The same colour for the same value where the values are not listed in the rule. */
const turn = (text: string) => { let h = 0; for (const c of text.toLowerCase()) h = (h * 31 + c.codePointAt(0)!) >>> 0; return h; };

/** The colours offered for a chip, and those taken in turn by themselves: red says that something
 *  is wrong, so a person has to choose it. A rule that already names another one keeps it. */
export const CHIP_CHOICES = CHIP_TONES.filter(([name]) => name !== "pink");
const IN_TURN = ["gray", "green", "teal", "slate", "olive"];

/** The colour name a value's chip has. */
export function chipColor(v: Pick<SheetValidation, "list" | "chip_colors">, text: string): string {
  const same = (x: string) => x.toLowerCase() === text.toLowerCase();
  const own = v.chip_colors?.find((c) => same(c.value))?.color;
  if (own) return own;
  const at = v.list?.findIndex(same) ?? -1;
  return IN_TURN[(at >= 0 ? at : turn(text)) % IN_TURN.length];
}

export function toneOf(name: string, dark: boolean): { fill: string; ink: string } {
  const t = CHIP_TONES.find((x) => x[0] === name) ?? CHIP_TONES[0], [fill, ink] = t[dark ? 3 : 2];
  return { fill, ink };
}

/** What a cell with a list holds, as its values. */
export const valuesIn = (v: Pick<SheetValidation, "several">, text: string): string[] => (v.several ? text.split(",").map((t) => t.trim()).filter(Boolean) : text ? [text] : []);

export function chipsOf(v: SheetValidation, text: string, dark: boolean): Chip[] {
  return valuesIn(v, text).map((t) => ({ text: t, ...toneOf(chipColor(v, t), dark) }));
}

/** Choose several values of a list, under a cell. `done` gets the values once, when it closes. */
export function pickSeveral(o: { label: string; values: string[]; now: string[]; left: number; top: number; above: number; done: (values: string[]) => void; focus: () => void }): void {
  const low = (t: string) => t.toLowerCase(), on = new Set(o.now.map(low));
  const boxes = o.values.map((v) => ({ v, box: el("input", { type: "checkbox", checked: on.has(low(v)) }) as HTMLInputElement }));
  const abort = new AbortController();
  const close = (keep: boolean) => {
    if (abort.signal.aborted) return;
    abort.abort();
    pop.remove();
    o.focus();
    // What the cell holds and the list does not offer stays.
    if (keep) o.done([...o.now.filter((t) => !o.values.some((v) => low(v) === low(t))), ...boxes.filter((b) => b.box.checked).map((b) => b.v)]);
  };
  const pop = el("div", { class: "menu pick-several", role: "dialog", "aria-label": o.label },
    el("div", { class: "pick-several-list" }, ...boxes.map((b) => el("label", { class: "menu-item side-check" }, b.box, el("span", {}, b.v)))),
    el("div", { class: "side-actions" }, el("button", { class: "btn btn-small", type: "button", onclick: () => { for (const b of boxes) b.box.checked = false; } }, "Clear"), el("button", { class: "btn btn-small btn-primary", type: "button", onclick: () => close(true) }, "Done")));
  pop.addEventListener("keydown", (e) => {
    const at = boxes.findIndex((b) => b.box === document.activeElement);
    if (e.key === "Escape") close(false);
    else if (e.key === "Enter" && at >= 0) close(true);
    else if ((e.key === "ArrowDown" || e.key === "ArrowUp") && at >= 0) boxes[(at + (e.key === "ArrowDown" ? 1 : boxes.length - 1)) % boxes.length].box.focus();
    else if (e.key === "Tab") {
      const all = [...pop.querySelectorAll<HTMLElement>("input, button")], end = e.shiftKey ? all[0] : all[all.length - 1];
      if (document.activeElement !== end) return;
      (e.shiftKey ? all[all.length - 1] : all[0]).focus();
    } else return;
    e.preventDefault(); e.stopPropagation();
  });
  document.addEventListener("pointerdown", (e) => { if (!pop.contains(e.target as Node)) close(true); }, { capture: true, signal: abort.signal });
  document.body.append(pop);
  Object.assign(pop.style, { left: `${Math.max(8, Math.min(o.left, innerWidth - pop.offsetWidth - 8))}px`, top: `${o.top + pop.offsetHeight > innerHeight - 8 ? Math.max(8, o.above - pop.offsetHeight) : o.top}px` });
  boxes[0]?.box.focus();
}
