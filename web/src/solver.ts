// The solver: the largest or smallest result of a formula, or a wanted one, by changing cells
// within limits. The answer is shown first and written only when the person keeps it.
import { formatCount } from "./format";
import type { CellArea, LimitKind, SolveAim, Solved, SolveMethod, SolveModel } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { areaText } from "./shell/rulespanel";
import { areaHere, areasHere, button, cellsField, checkBox, brief as briefly, field, namedSpot, outcomeLine, pickable, rowList, spotHere, spotText, textInput, type Outcome, type SheetHost } from "./sheettools";
import { busy, dialogParts, el, FieldError, formErrors, isBusy, openModal, toast } from "./ui";

const KINDS: [LimitKind, string][] = [["le", "≤ at most"], ["eq", "= equal to"], ["ge", "≥ at least"], ["whole", "whole number"], ["binary", "0 or 1"]];
/** The last model of each sheet, for this visit. */
const models = new Map<number, SolveModel>();
let runs = 0;

const number = (text: string): number | null => { const n = Number(text.replace(/[,\s]/g, "")); return text.trim() && Number.isFinite(n) ? n : null; };

export function solverDialog(host: SheetHost): void {
  const sheet = host.sheet()!, was = models.get(sheet.id), { rpc } = host;
  const cell = textInput(spotText(was?.cell ?? host.cell()), "D10");
  const aim = selectBox({ "aria-label": "Aim" }, el("option", { value: "max" }, "As large as possible"), el("option", { value: "min" }, "As small as possible"), el("option", { value: "value" }, "This value"));
  aim.value = was?.aim ?? "max";
  const goal = textInput(was?.value === undefined ? "" : String(was.value), "1000"), goalField = field("Value", goal);
  const by = textInput(was?.by.map(areaText).join(", ") ?? "", "B2:B6");
  const limits = rowList("Limit", "Add a limit", () => limitRow());
  const rowOf = new WeakMap<HTMLElement, () => SolveModel["limits"] extends (infer L)[] | undefined ? L | null : never>();
  function limitRow(l?: NonNullable<SolveModel["limits"]>[number]): HTMLElement[] {
    const cells = textInput(l ? areaText(l.cells) : "", "D2:D5", "Cells"), kind = selectBox({ "aria-label": "Kind of limit" }, ...KINDS.map(([v, t]) => el("option", { value: v }, t)));
    kind.value = l?.kind ?? "le";
    const right = textInput(l?.area ? areaText(l.area) : l?.value === undefined ? "" : String(l.value), "100 or E2:E5", "Limit");
    const show = () => { right.hidden = right.disabled = kind.value === "whole" || kind.value === "binary"; };
    kind.addEventListener("change", show); show();
    rowOf.set(cells, () => {
      if (!cells.value.trim() && !right.value.trim()) return null;
      const base = { cells: areaHere(host, cells), kind: kind.value as LimitKind };
      if (right.disabled) return base;
      const n = number(right.value);
      return n === null ? { ...base, area: areaHere(host, right) } : { ...base, value: n };
    });
    return [pickable(host, "Cells of a limit", cells), kind, right];
  }
  for (const l of was?.limits ?? []) limits.add(limitRow(l));
  if (!was) limits.add();
  const positive = checkBox("Changing cells are zero or more", was?.positive ?? true);
  const method = selectBox({ "aria-label": "Method" }, el("option", { value: "auto" }, "Automatic"), el("option", { value: "linear" }, "Linear"), el("option", { value: "search" }, "Search"));
  method.value = was?.method ?? "auto";
  const seconds = el("input", { type: "number", min: "1", max: "60", value: String(was?.seconds ?? 20) });
  const says = outcomeLine(), error = el("div", { class: "dialog-error", role: "alert" }), found = el("div", { class: "clean-preview solver-found", tabindex: "0", role: "region", "aria-label": "Values found", hidden: true });
  const solve = el("button", { class: "btn btn-primary", type: "submit" }, "Solve");
  let stopped = () => {};
  const stop = button("Stop", () => { stopped = busy(stop); if (run) void rpc.call("solve_stop", { run }).catch(() => undefined); });
  const cancel = button("Cancel", () => close());
  const keep = button("Keep solution", () => void write(), "btn-primary"), restore = button("Keep original values", () => close());
  // While it works and once it has an answer, the form is one line: the answer is what counts.
  const brief = el("span", {}), change = button("Edit", () => { again(); by.focus(); }, "btn-small"), folded = el("div", { class: "solver-brief", hidden: true }, brief, change);
  let run: string | null = null, answer: Solved | null = null, shut = false;
  const asks = el("div", { class: "what-asks" });
  const show = (state: "ask" | "run" | "answer") => {
    const none = state === "answer" && !answer?.cells.length;
    solve.hidden = state !== "ask" && !none; cancel.hidden = state !== "ask"; stop.hidden = state !== "run"; stopped();
    // Without values to keep, what is left is to change the model and try again.
    // Pressing the button leaves a field, which comes here: Safari drops the press when the text
    // under the pointer is replaced, even by the same one.
    const ask = none ? "Solve again" : "Solve";
    if (solve.textContent !== ask) solve.textContent = ask;
    restore.textContent = none ? "Close" : "Keep original values";
    keep.hidden = state !== "answer" || none; restore.hidden = state !== "answer";
    asks.hidden = !(folded.hidden = state === "ask" || none); change.hidden = state === "run";
    found.hidden = state !== "answer" || none;
  };
  const showGoal = () => { goalField.hidden = aim.value !== "value"; };
  aim.addEventListener("change", showGoal); showGoal();
  // Another model makes the shown answer old.
  const again = () => { if (run) return; answer = null; says.say(""); errors.clear(); show("ask"); };
  asks.addEventListener("input", again); asks.addEventListener("change", again);
  asks.append(cellsField(host, "Target cell", cell, "The formula to work towards.", "cell"), el("div", { class: "field-row" }, field("Aim for", aim), goalField), cellsField(host, "By changing cells", by, "Cells that hold numbers. Commas between ranges.", "ranges"),
    el("div", { class: "field" }, el("span", {}, "Limits"), limits.node), positive.node, el("div", { class: "field-row" }, field("Method", method), field("Maximum seconds", seconds)));

  const read = (): SolveModel => {
    const wanted = number(goal.value);
    if (aim.value === "value" && wanted === null) throw new FieldError(goal, "Write a number.");
    const objective = spotHere(host, cell), by_ = areasHere(host, by);
    return {
      cell: objective, aim: aim.value as SolveAim, ...(aim.value === "value" ? { value: wanted! } : {}), by: by_ as CellArea[],
      limits: [...limits.node.querySelectorAll<HTMLElement>(".what-row > .pick-field > input")].map((i) => rowOf.get(i)?.() ?? null).filter((l) => l !== null),
      positive: positive.input.checked, method: method.value as SolveMethod, seconds: Math.max(1, Math.min(60, Number(seconds.value) || 20)),
    };
  };
  /** The model in a line: "D26 as small as possible, by changing B2:C25, 1 limit". */
  const inShort = (m: SolveModel): string => {
    const n = m.limits?.length ?? 0;
    return `${spotText(m.cell)} ${m.aim === "max" ? "as large as possible" : m.aim === "min" ? "as small as possible" : `= ${host.like(m.cell, m.value!)}`}, by changing ${m.by.map(areaText).join(", ")}, ${n ? `${formatCount(n)} ${n === 1 ? "limit" : "limits"}` : "no limits"}`;
  };
  const how = (s: Solved): Outcome => (s.outcome === "best" || s.outcome === "found" ? "good" : s.outcome === "stopped" || s.outcome === "late" ? "plain" : "bad");
  const result = (s: Solved, m: SolveModel): string => {
    const name = spotText(m.cell), at = s.result === undefined ? "" : `${name} = ${briefly(host, m.cell, s.result)}.`, broken = s.unmet ? ` ${formatCount(s.unmet)} ${s.unmet === 1 ? "limit is" : "limits are"} not met.` : "";
    switch (s.outcome) {
      case "best": return `Best solution found. ${at}`;
      case "found": return `A solution was found. ${at} The search cannot prove that no better one exists.`;
      case "impossible": return "No values meet all the limits. Change or remove a limit, then solve again.";
      case "unmet": return s.cells.length ? `No solution was found.${broken || ` ${at}`} These values come closest.` : "No solution was found. Change a limit or the starting values, then solve again.";
      case "endless": return `${name} can ${m.aim === "min" ? "fall" : "grow"} without end. Add a limit, then solve again.`;
      case "stopped": return s.cells.length ? `Stopped early. Best result so far: ${at}${broken}` : "Stopped before a solution was found.";
      case "late": return s.cells.length ? `The time ran out. ${at}${broken} More seconds may give a better one.` : "The time ran out before a solution was found. More seconds may find one.";
    }
  };
  const start = async () => {
    errors.clear(); says.say(""); answer = null;
    let model: SolveModel;
    try { model = read(); } catch (e) { errors.show(e); return; }
    models.set(sheet.id, model);
    const mine = run = `${Date.now().toString(36)}-${++runs}`;
    says.say("Solving…", "run");
    brief.textContent = inShort(model);
    show("run"); stop.focus();
    const look = setInterval(() => void rpc.call("solve_progress", { run: mine }).then((p) => {
      if (run === mine && p.running) says.say(`Solving… ${formatCount(p.tried)} tried${p.best === undefined ? "" : `, best so far ${briefly(host, model.cell, p.best)}`}`, "run");
    }, () => undefined), 400);
    try {
      answer = await rpc.call("solve", { sheet: sheet.index, model, run: mine });
      if (shut) return;
      says.say(result(answer, model), how(answer));
      found.replaceChildren(el("table", {}, el("thead", {}, el("tr", {}, el("th", {}, "Cell"), el("th", { class: "num" }, "Current"), el("th", { class: "num" }, "Solution"))),
        el("tbody", {}, ...answer.cells.slice(0, 200).map((c) => el("tr", {}, el("td", {}, namedSpot(host, c)), el("td", { class: "num" }, c.before === undefined ? "empty" : briefly(host, c, c.before)), el("td", { class: "num" }, briefly(host, c, c.value)))))));
      run = null; show("answer");
      says.node.scrollIntoView({ block: "nearest" });
      (keep.hidden ? solve : keep).focus();
    } catch (e) { if (!shut) { says.say(""); run = null; show("ask"); errors.show(e); solve.focus(); } } finally { clearInterval(look); }
  };
  const write = async () => {
    if (!answer || isBusy(keep)) return;
    const free = busy(keep);
    try {
      const rows = answer.cells.map((c) => c.row), row = Math.min(...rows);
      await rpc.call("sheet_set", { sheet: sheet.index, layout: host.layout(sheet.id, { row, rows: Math.max(...rows) - row + 1 }), inputs: answer.cells.map((c) => ({ row: c.row, column: c.column, value: String(c.value), base: host.had(c) })), reads: [{ sheet: sheet.index, area: { ...models.get(sheet.id)!.cell, rows: 1, columns: 1 } }] });
      const n = answer.cells.length;
      close(); await host.changed();
      toast(`${formatCount(n)} ${n === 1 ? "cell" : "cells"} changed by the solver`, "success", 5000, host.back());
    } catch (e) { free(); errors.show(e); }
  };
  const close = () => { shut = true; if (run) void rpc.call("solve_stop", { run }).catch(() => undefined); modal.close(); host.focus(); };
  const form = el("form", { class: "dialog sheet-dialog solver-dialog", onsubmit: (e: Event) => { e.preventDefault(); if (!run && !answer?.cells.length) void start(); } },
    ...dialogParts("Solver", [folded, asks, says.node, found, error], [cancel, restore, solve, stop, keep], () => close()));
  const errors = formErrors(form, error);
  show("ask");
  const modal = openModal(form, close);
  by.focus();
}
