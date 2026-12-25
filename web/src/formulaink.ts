// The colours of the references inside a formula being typed. A text field shows one colour, so the
// same text lies over it in several; the field keeps the caret, the selection and the typing.

import type { ReferenceToken } from "./references";
import { el } from "./ui";

const inks = new WeakMap<HTMLTextAreaElement, { node: HTMLElement; text: HTMLElement }>();
const COPIED = ["fontFamily", "fontSize", "fontWeight", "lineHeight", "letterSpacing", "textAlign", "whiteSpace", "overflowWrap", "wordBreak", "tabSize", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft"] as const;

/** Colour the references of a field; none: the field shows its own text again. */
export function inkReferences(field: HTMLTextAreaElement, tokens: ReferenceToken[]): void {
  let ink = inks.get(field);
  if (!tokens.length) {
    if (ink) ink.node.hidden = true;
    field.classList.remove("inked");
    return;
  }
  if (!ink) {
    const text = el("div", { class: "formula-ink-text" });
    ink = { text, node: el("div", { class: "formula-ink", "aria-hidden": "true" }, text) };
    inks.set(field, ink);
    field.after(ink.node);
    field.addEventListener("scroll", () => placeInk(field));
    new ResizeObserver(() => placeInk(field)).observe(field);
  }
  const parts: (Node | string)[] = [], { value } = field;
  let at = 0;
  for (const t of tokens) {
    if (t.start < at) continue;
    parts.push(value.slice(at, t.start), el("span", { class: `reference-color-${t.hue}` }, value.slice(t.start, t.end)));
    at = t.end;
  }
  // The mark keeps a last empty line as high as the field has it.
  ink.text.replaceChildren(...parts, `${value.slice(at)}\u200b`);
  ink.node.hidden = false;
  field.classList.add("inked");
  placeInk(field);
}

/** The field moved, grew or scrolled. */
export function placeInk(field: HTMLTextAreaElement): void {
  const ink = inks.get(field);
  if (!ink || ink.node.hidden) return;
  const from = getComputedStyle(field), { node, text } = ink;
  if (from.display === "none") { node.hidden = true; return; }
  for (const name of COPIED) text.style[name] = from[name];
  Object.assign(node.style, { left: `${field.offsetLeft + field.clientLeft}px`, top: `${field.offsetTop + field.clientTop}px`, width: `${field.clientWidth}px`, height: `${field.clientHeight}px` });
  text.style.transform = `translate(${-field.scrollLeft}px, ${-field.scrollTop}px)`;
}
