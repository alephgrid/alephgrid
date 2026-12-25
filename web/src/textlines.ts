// Text of several lines in the cell editor and the formula bar.

/** Alt+Enter (Option on a Mac): a line break in the text, where Enter alone saves it. */
export const isLineBreak = (e: KeyboardEvent): boolean => e.key === "Enter" && e.altKey && !e.ctrlKey && !e.metaKey && !e.isComposing;

export function insertLineBreak(field: HTMLTextAreaElement): void {
  field.setRangeText("\n", field.selectionStart, field.selectionEnd, "end");
  field.dispatchEvent(new Event("input", { bubbles: true }));
  field.scrollTop = field.scrollHeight;
}

/** Fit the editor over its cell: one line stands in the middle of the cell, several start at its
 *  top and take the room they need down to `room`. All in CSS pixels. */
export function editorLines(editor: HTMLTextAreaElement, several: boolean, cell: number, room: number, zoom: number): void {
  const line = 18 * zoom, border = 4, { style } = editor;
  style.lineHeight = `${line}px`;
  style.whiteSpace = several ? "pre-wrap" : "pre";
  style.overflowY = "hidden";
  style.paddingTop = `${several ? 1 : Math.max(0, (cell - border - line) / 2)}px`;
  if (!several) return;
  const wants = editor.scrollHeight + border, most = Math.max(cell, room);
  style.height = `${Math.min(most, Math.max(cell, wants))}px`;
  if (wants > most) style.overflowY = "auto";
}
