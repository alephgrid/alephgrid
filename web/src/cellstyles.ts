// The gallery of cell styles: several formats under one name. The built-in ones and those made
// in the workbook; a click gives the selected cells the style.

import "./cellstyles.css";
import { fontStack } from "./celltext";
import { readable } from "./contrast";
import { icon } from "./icons";
import type { Rpc } from "./api";
import { THEME_EVENT } from "./theme";
import type { CellLine, CellStyle, NamedCellStyle } from "./protocol";
import { confirmDialog, dialogParts, el, formDialog, openModal, toastError } from "./ui";

export interface CellStylesHost {
  rpc: Rpc;
  sheet: number;
  /** The active cell: a new style is made of its formats. */
  row: number;
  column: number;
  apply(name: string): Promise<void>;
  closed(): void;
}

const CSS_LINES: Record<string, string> = { thin: "1px solid", medium: "2px solid", thick: "3px solid", dashed: "1px dashed", dotted: "1px dotted", hair: "1px dotted", double: "3px double" };

/** A cell's look on a button. */
function dress(node: HTMLElement, st: CellStyle): void {
  const root = getComputedStyle(document.documentElement), v = (n: string) => root.getPropertyValue(n).trim(), bg = v("--grid-bg");
  const text = readable(st.color ?? v("--text"), st.fill, bg), s = node.style;
  s.background = st.fill ?? bg;
  s.color = text;
  s.fontWeight = st.b ? "600" : "400";
  s.fontStyle = st.i ? "italic" : "normal";
  s.fontSize = `${Math.min(st.size ?? 13, 18)}px`;
  s.fontFamily = fontStack(st.font, v("--font-grid"));
  s.textDecoration = [st.u ? "underline" : "", st.s ? "line-through" : ""].join(" ").trim() || "none";
  if (st.uu) s.textDecorationStyle = "double";
  const side = (key: "t" | "r" | "b" | "l") => {
    const line: CellLine | undefined = st.borders?.includes(key) ? st.lines?.[key] ?? { style: "thin" } : undefined;
    return line ? `${CSS_LINES[line.style] ?? "1px solid"} ${line.color ? readable(line.color, undefined, bg) : text}` : "0";
  };
  s.borderTop = side("t"); s.borderRight = side("r"); s.borderBottom = side("b"); s.borderLeft = side("l");
}

export async function openCellStyles(host: CellStylesHost): Promise<void> {
  let styles: NamedCellStyle[];
  try { styles = await host.rpc.call("sheet_cell_styles", {}); } catch (e) { toastError(e); host.closed(); return; }
  const error = el("div", { class: "dialog-error", role: "alert" });
  const list = el("div", { class: "cs-list" });
  const finish = () => { window.removeEventListener(THEME_EVENT, show); modal.close(); host.closed(); };
  const group = (title: string, items: NamedCellStyle[]) => !items.length ? [] : [el("h3", {}, title), el("div", { class: "cs-grid" }, ...items.map((s) => {
    const face = el("span", { class: "cs-face" }, s.name);
    dress(face, s.style);
    return el("div", { class: "cs-item" },
      el("button", { class: "cs-pick", type: "button", title: s.name, onclick: async () => {
        try { await host.apply(s.name); finish(); } catch (e) { error.textContent = (e as Error).message; }
      } }, face),
      s.own ? el("button", { class: "icon-btn", type: "button", "aria-label": `Delete the style ${s.name}`, title: "Delete", onclick: async () => {
        if (!(await confirmDialog(`Delete the style ${s.name}?`, "Cells that have it keep their formats.", "Delete"))) return;
        try { await host.rpc.call("sheet_cell_style_delete", { name: s.name }); await reload(); } catch (e) { error.textContent = (e as Error).message; }
      } }, icon("trash")) : null);
  }))];
  // The built-in ones by what they are for; one that is in no group stands with the first.
  const MEANING = ["good", "neutral", "bad", "input", "calculation", "note"], NUMBER = ["currency", "percent"];
  const show = () => {
    const base = styles.filter((s) => !s.own), of = (names: string[]) => names.flatMap((n) => base.filter((s) => s.name.toLowerCase() === n));
    list.replaceChildren(...group("Text", base.filter((s) => ![...MEANING, ...NUMBER].includes(s.name.toLowerCase()))), ...group("Meaning", of(MEANING)), ...group("Number", of(NUMBER)), ...group("This workbook", styles.filter((s) => s.own)));
  };
  const reload = async () => { styles = await host.rpc.call("sheet_cell_styles", {}); show(); list.querySelector<HTMLElement>("button")?.focus(); };
  const make = async () => {
    const v = await formDialog("New cell style", [{ name: "name", label: "Name", hint: "It takes the formats of the active cell, and is saved with the workbook." }], "Save style", async (x) => {
      try { await host.rpc.call("sheet_cell_style_save", { name: x.name, sheet: host.sheet, row: host.row, column: host.column }); return null; } catch (e) { return (e as Error).message; }
    }, { parts: [] });
    if (v) await reload().catch(toastError);
  };
  const dialog = el("section", { class: "dialog sheet-dialog cs-dialog" }, ...dialogParts("Cell styles", [list, error],
    [el("button", { class: "btn sheet-dialog-other", type: "button", onclick: () => void make() }, "New style from selection…"), el("button", { class: "btn", type: "button", onclick: () => finish() }, "Close")], () => finish()));
  const modal = openModal(dialog, finish);
  window.addEventListener(THEME_EVENT, show);
  show();
  list.querySelector<HTMLElement>("button")?.focus();
}
