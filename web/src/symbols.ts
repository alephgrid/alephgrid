// The dialogs that put special characters into a cell, and icons on the sheet.
import { icon, type IconName } from "./icons";
import { SHEET_ICONS } from "./sheetshapes";
import { dialogParts, el, openModal } from "./ui";

/** Characters by kind, each with the name it is found and read by. */
const SYMBOLS: [string, [string, string][]][] = [
  ["Currency", [["€", "Euro"], ["£", "Pound"], ["¥", "Yen"], ["₹", "Rupee"], ["₩", "Won"], ["₽", "Ruble"], ["₺", "Lira"], ["₫", "Dong"], ["₪", "Shekel"], ["₴", "Hryvnia"], ["₦", "Naira"], ["₱", "Peso"], ["฿", "Baht"], ["₿", "Bitcoin"], ["¢", "Cent"], ["¤", "Any currency"]]],
  ["Arrows", [["←", "Left arrow"], ["→", "Right arrow"], ["↑", "Up arrow"], ["↓", "Down arrow"], ["↔", "Left and right arrow"], ["↕", "Up and down arrow"], ["↖", "Up left arrow"], ["↗", "Up right arrow"], ["↘", "Down right arrow"], ["↙", "Down left arrow"], ["⇐", "Double left arrow"], ["⇒", "Double right arrow"], ["⇔", "Double left and right arrow"], ["↩", "Return arrow"], ["↻", "Clockwise arrow"], ["▲", "Up triangle"], ["▼", "Down triangle"], ["◀", "Left triangle"], ["▶", "Right triangle"]]],
  ["Math", [["±", "Plus or minus"], ["×", "Times"], ["÷", "Divided by"], ["−", "Minus"], ["≈", "About equal"], ["≠", "Not equal"], ["≤", "Less or equal"], ["≥", "Greater or equal"], ["∞", "Infinity"], ["√", "Square root"], ["∑", "Sum"], ["∏", "Product"], ["∫", "Integral"], ["∂", "Partial derivative"], ["∆", "Difference"], ["∈", "Element of"], ["∩", "Intersection"], ["∪", "Union"], ["⊂", "Subset"], ["∀", "For all"], ["∃", "There exists"], ["¬", "Not"], ["∧", "And"], ["∨", "Or"], ["½", "One half"], ["¼", "One quarter"], ["¾", "Three quarters"], ["⅓", "One third"], ["²", "Squared"], ["³", "Cubed"], ["‰", "Per thousand"], ["°", "Degree"]]],
  ["Greek", [..."ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩ"].flatMap((c, i): [string, string][] => { const name = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa", "lambda", "mu", "nu", "xi", "omicron", "pi", "rho", "sigma", "tau", "upsilon", "phi", "chi", "psi", "omega"][i]; return [[c, `Capital ${name}`], [c.toLowerCase(), `Small ${name}`]]; })],
  ["Accents", accents()],
  ["Marks", [["✓", "Check mark"], ["✗", "Cross mark"], ["★", "Star"], ["☆", "Hollow star"], ["●", "Dot"], ["○", "Circle"], ["■", "Square"], ["□", "Hollow square"], ["◆", "Diamond"], ["•", "Bullet"], ["…", "Ellipsis"], ["–", "En dash"], ["—", "Em dash"], ["“", "Left double quote"], ["”", "Right double quote"], ["‘", "Left single quote"], ["’", "Right single quote"], ["«", "Left angle quote"], ["»", "Right angle quote"], ["§", "Section"], ["¶", "Paragraph"], ["†", "Dagger"], ["©", "Copyright"], ["®", "Registered"], ["™", "Trademark"], ["№", "Number"], ["µ", "Micro"], ["¿", "Upside down question mark"], ["¡", "Upside down exclamation mark"]]],
];

function accents(): [string, string][] {
  const marks: Record<string, string> = { "\u0300": "grave", "\u0301": "acute", "\u0302": "circumflex", "\u0303": "tilde", "\u0308": "two dots", "\u030A": "ring", "\u0327": "cedilla", "\u030C": "caron", "\u0304": "long", "\u0328": "ogonek" };
  const plain: Record<string, string> = { "ß": "Sharp s", "Æ": "Capital ae", "æ": "Small ae", "Ø": "Capital o with stroke", "ø": "Small o with stroke", "Œ": "Capital oe", "œ": "Small oe", "Ł": "Capital l with stroke", "ł": "Small l with stroke", "Đ": "Capital d with stroke", "đ": "Small d with stroke", "ı": "Dotless i" };
  return [..."ÀÁÂÃÄÅĀĄàáâãäåāąÇĆČçćčĎďÈÉÊËĒĘĚèéêëēęěÌÍÎÏĪìíîïīÑŃŇñńňÒÓÔÕÖŌòóôõöōŘřŚŠśšŤťÙÚÛÜŮŪùúûüůūÝýÿŹŽźž", ...Object.keys(plain)].map((c) => {
    const [base, mark] = c.normalize("NFD");
    return [c, plain[c] ?? `${base === base.toUpperCase() ? "Capital" : "Small"} ${base.toLowerCase()} ${marks[mark] ?? "accent"}`];
  });
}

/** A grid of buttons where the arrow keys move: one stop for the Tab key. */
function choices(label: string, list: { face: Node | string; name: string; pick: () => void }[], cls: string): HTMLElement {
  const buttons = list.map((x, i) => el("button", { class: cls, type: "button", title: x.name, "aria-label": x.name, tabindex: i ? "-1" : "0", onclick: x.pick }, x.face));
  const box = el("div", { class: "symbol-grid", role: "group", "aria-label": label }, ...buttons);
  box.addEventListener("keydown", (e) => {
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (at < 0) return;
    const columns = Math.max(1, buttons.filter((b) => b.offsetTop === buttons[0].offsetTop).length);
    const to = { ArrowRight: at + 1, ArrowLeft: at - 1, ArrowDown: at + columns, ArrowUp: at - columns, Home: 0, End: buttons.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    if (!buttons[to]) return;
    buttons[at].tabIndex = -1; buttons[to].tabIndex = 0;
    buttons[to].focus();
  });
  return box;
}

/** Several grids under their headings, in one list. */
const grouped = (groups: [string, HTMLElement][]): HTMLElement[] => groups.flatMap(([name, grid]) => [el("h3", { class: "symbol-kind" }, name), grid]);

/** Put special characters into a cell's text. `start` and `end` are the caret in it. Resolves
 *  with the new text, or null. */
export function symbolDialog(cell: string, text: string, start = text.length, end = text.length): Promise<string | null> {
  return new Promise((resolve) => {
    const done = (v: string | null) => { modal.close(); resolve(v); };
    const input = el("input", { class: "side-input", type: "text", value: text, autocomplete: "off", spellcheck: "false" });
    const find = el("input", { class: "side-input", type: "search", placeholder: "Euro, arrow, alpha", autocomplete: "off", "aria-label": "Search symbols" });
    const said = el("p", { class: "sr-only", role: "status" });
    const put = (c: string, name: string) => { input.setRangeText(c, input.selectionStart ?? input.value.length, input.selectionEnd ?? input.value.length, "end"); said.textContent = `${name} added`; };
    const area = el("div", { class: "symbol-list", tabindex: "-1" });
    let group = "All";
    const tabs = ["All", ...SYMBOLS.map(([name]) => name)].map((name) => el("button", { type: "button", "data-name": name, onclick: () => { group = name; find.value = ""; draw(); area.scrollTop = 0; } }, name));
    const draw = () => {
      const q = find.value.trim().toLowerCase();
      const grid = (label: string, list: [string, string][]) => choices(label, list.map(([c, name]) => ({ face: c, name, pick: () => put(c, name) })), "symbol");
      // A search goes through all of them.
      for (const t of tabs) t.setAttribute("aria-pressed", String((q ? "All" : group) === t.dataset.name));
      if (!q) { area.replaceChildren(...(group === "All" ? grouped(SYMBOLS.map(([name, list]) => [name, grid(name, list)])) : [grid(group, SYMBOLS.find(([name]) => name === group)![1])])); return; }
      const list = SYMBOLS.flatMap(([, l]) => l).filter(([c, name]) => c === find.value.trim() || name.toLowerCase().includes(q));
      area.replaceChildren(list.length ? grid("Found symbols", list) : el("p", { class: "side-note" }, `No symbol is named “${find.value.trim()}”. Try euro, arrow or alpha.`));
    };
    find.addEventListener("input", draw);
    draw();
    const form = el("form", { class: "dialog sheet-dialog symbol-dialog", onsubmit: (e: Event) => { e.preventDefault(); done(input.value); } },
      ...dialogParts("Symbols", [
        el("label", { class: "side-field" }, el("span", {}, cell), input),
        el("label", { class: "side-field" }, el("span", {}, "Search symbols"), find),
        el("div", { class: "seg-pair symbol-tabs", role: "group", "aria-label": "Kind of symbol" }, ...tabs), area, said,
      ], [el("button", { class: "btn", type: "button", onclick: () => done(null) }, "Cancel"), el("button", { class: "btn btn-primary", type: "submit" }, "Insert")], () => done(null)));
    const modal = openModal(form, () => done(null));
    input.setSelectionRange(start, end);
    find.focus();
  });
}

/** Choose one of the product's icons. */
export function iconDialog(): Promise<IconName | null> {
  return new Promise((resolve) => {
    const done = (v: IconName | null) => { modal.close(); resolve(v); };
    const find = el("input", { class: "side-input", type: "search", placeholder: "Star, folder, lock", autocomplete: "off", "aria-label": "Search icons" });
    const area = el("div", { class: "symbol-list", tabindex: "-1" });
    const draw = () => {
      const q = find.value.trim().toLowerCase();
      const found = SHEET_ICONS.map(([kind, list]): [string, [IconName, string][]] => [kind, list.filter(([, name]) => name.toLowerCase().includes(q) || kind.toLowerCase() === q)]).filter(([, list]) => list.length);
      area.replaceChildren(...(found.length ? grouped(found.map(([kind, list]) => [kind, choices(kind, list.map(([name, label]) => ({ face: icon(name, 20), name: label, pick: () => done(name) })), "symbol")])) : [el("p", { class: "side-note" }, `No icon is named “${find.value.trim()}”. Try star, arrow or people.`)]));
    };
    find.addEventListener("input", draw);
    draw();
    const modal = openModal(el("div", { class: "dialog sheet-dialog symbol-dialog" }, ...dialogParts("Icons", [el("label", { class: "side-field" }, el("span", {}, "Search icons"), find), area],
      [el("button", { class: "btn", type: "button", onclick: () => done(null) }, "Cancel")], () => done(null))), () => done(null));
    find.focus();
  });
}
