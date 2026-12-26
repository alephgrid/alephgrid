// Custom functions in the right-hand slot: the workbook's own functions as a list, and an editor
// for one of them. The panel keeps the grid in view and gets wider for long code. Drafts stay
// while it is closed. Saving publishes a version on the server and puts it in use here.

import { RpcError, type Rpc } from "../api";
import { codeEditor, lineOf, type Problem } from "../codeeditor";
import { argumentsOf, described, inUse, shown, TEST_ERRORS, typeOf, type ValueType } from "../functions";
import { icon } from "../icons";
import type { ArgumentType, FunctionDefinition, FunctionKind, FunctionTest, FunctionTestResult, FunctionUsage, TestValue, WorkbookFunction } from "../protocol";
import { VIEW_ONLY } from "../roles";
import { store, stored } from "../storage";
import { busy, confirmDialog, currentOpener, disabledFor, el, formDialog, isBusy, markInvalid, pointerDrag, refusal, showMenu, toast } from "../ui";
import { selectBox } from "./dropdown";

export interface FunctionPanel {
  /** Show the panel: the list, the function `name`, or what was open before. */
  open(name?: string): void;
  close(): void;
  readonly isOpen: boolean;
  /** While the connection is down drafts can be edited, but nothing that needs the server starts. */
  setConnection(state: "open" | "closed" | "paused"): void;
  /** A viewer reads the functions but cannot change, run or save them. */
  setViewOnly(viewOnly: boolean): void;
}

interface FunctionPanelHost {
  rpc: Rpc;
  allowSql: boolean;
  mount(panel: HTMLElement): void;
  closed(): void;
  /** A function was saved, renamed or deleted. */
  changed(): void;
  /** Open "Add column" with a call of the function; null when the sheet has no Table. */
  addColumn(call: (columns: string[]) => string): (() => void) | null;
}

const OFFLINE = "Not connected: waiting for the server to reconnect";
const PAUSED = "Paused: work in the workbook to resume it";
const WIDTH_KEY = "alephgrid-fn-panel-width";
const MIN_WIDTH = 360, GRID_MIN = 560, DEFAULT_WIDTH = 480;
const LANGUAGE: Record<FunctionKind, string> = { sql: "SQL", python: "Python", formula: "Formula" };

interface Draft {
  name: string; kind: FunctionKind; args: string; source: string; documentation: string;
  tests: FunctionTest[]; returns: NonNullable<FunctionDefinition["returns"]>; volatile: boolean; dependencies: string;
  /** What to try it with, by argument. */
  tries: string[];
}
type Part = "name" | "kind" | "args" | "returns" | "source";

const EMPTY: Draft = { name: "", kind: "formula", args: "", source: "", documentation: "", tests: [], returns: "number", volatile: false, dependencies: "{}", tries: [] };

const STARTERS: Draft[] = [
  { ...EMPTY, name: "WITH_TAX", kind: "sql", args: "net, rate", documentation: "Adds tax to a net price and rounds to cents.",
    source: "ROUND(\n  CAST(net AS DOUBLE)\n  * (1 + CAST(rate AS DOUBLE)), 2)", tries: ["80", "0.25"] },
  { ...EMPTY, name: "CLEAN_CODE", kind: "python", args: "code", returns: "text", documentation: "Trims a product code, removes dashes and writes it in capitals.",
    source: "def clean_code(code):\n    if code is None:\n        return None\n    return str(code).strip().replace(\"-\", \"\").upper()\n", tries: [" ab-12 "] },
];

const argParts = (args: string): string[] => args.split(",").map((x) => x.trim()).filter(Boolean);
/** The names in `net: number, rate`. */
const argList = (args: string): string[] => argParts(args).map((a) => a.split(":")[0].trim());
const ARGUMENT_TYPES: ArgumentType[] = ["any", "number", "text", "boolean", "date"];
/** The types written after the names, as typed; undefined when none is. */
const argTypes = (args: string): string[] | undefined => {
  const types = argParts(args).map((a) => (a.includes(":") ? a.slice(a.indexOf(":") + 1).trim().toLowerCase() : "any"));
  return types.some((t) => t !== "any") ? types : undefined;
};
const plural = (n: number, noun: string): string => `${n} ${noun}${n === 1 ? "" : "s"}`;
const copyOf = (d: Draft): Draft => ({ ...d, tests: structuredClone(d.tests), tries: [...d.tries] });
const pythonStart = (name: string, args: string): string => `def ${name.toLowerCase() || "my_function"}(${argList(args).join(", ").toLowerCase() || "value"}):\n    return `;

/** What a saved version and a draft are compared by. */
function normalize(d: FunctionDefinition): string {
  return JSON.stringify({
    name: d.name.toUpperCase(), kind: d.kind, arguments: d.arguments, source: d.source, documentation: d.documentation,
    argument_types: d.argument_types?.some((t) => t !== "any") ? d.argument_types : null,
    tests: d.tests.map((t) => ({ arguments: t.arguments, expected: t.expected })),
    returns: d.kind === "python" ? d.returns ?? "number" : null, volatile: d.kind === "python" ? !!d.volatile : null,
  });
}

/** The same text as another type of value. */
function asType(v: TestValue, type: ValueType): TestValue {
  const text = shown(v);
  if (type === "entered") return text;
  if (type === "blank") return { type: "blank" };
  if (type === "error") return { type: "error", value: TEST_ERRORS.includes(text) ? text : "#N/A" };
  return { type: "text", value: text };
}
function isTestValue(v: unknown): v is TestValue {
  if (typeof v === "string") return true;
  if (!v || typeof v !== "object") return false;
  const t = v as { type?: unknown; value?: unknown };
  return t.type === "blank" || (t.type === "text" && typeof t.value === "string") || (t.type === "error" && typeof t.value === "string" && TEST_ERRORS.includes(t.value));
}

function draftOf(f: WorkbookFunction, version = f.pinned): Draft {
  const v = f.versions.find((x) => x.version === version)!, d = v.definition;
  return { name: d.name, kind: d.kind, args: argumentsOf(d).join(", "), source: d.source, documentation: d.documentation, tests: structuredClone(d.tests),
    returns: d.returns ?? "number", volatile: !!d.volatile, dependencies: JSON.stringify(v.dependencies),
    tries: d.tests[0]?.arguments.map(shown) ?? [] };
}

export function functionPanel(host: FunctionPanelHost): FunctionPanel {
  const { rpc } = host;
  let functions: WorkbookFunction[] | null = null;
  let listError = "";
  const usage = new Map<string, FunctionUsage>();
  /** Edited and not saved, by the name of the saved function; a new one has the name "". */
  const drafts = new Map<string, Draft>();
  /** What the editor shows: a saved function's name, "" for a new one, null for the list. */
  let at: string | null = null;
  let draft: Draft = copyOf(EMPTY);
  let isOpen = false, expanded = false, viewOnly = false;
  let connection: "open" | "closed" | "paused" = "open";
  /** Why Python cannot run here, in the server's words. */
  let pythonOff = "";
  let pythonAsked = false;
  /** What is in flight. */
  let running: "try" | "tests" | "save" | null = null, runId: number | null = null, cancelling = false;
  let tried: { result?: FunctionTestResult; error?: string; cancelled?: boolean } | null = null;
  let tested: { key: string; list: FunctionTestResult[]; error?: string; cancelled?: boolean } | null = null;
  /** The version whose use is being confirmed, with what it affects. */
  let impactFor: { version: number; usage: FunctionUsage | null; error?: string } | null = null;

  const blocked = (): string | false => viewOnly ? VIEW_ONLY : connection === "closed" ? OFFLINE : connection === "paused" ? PAUSED : false;
  const saved = (): WorkbookFunction | undefined => (at ? functions?.find((f) => f.name === at) : undefined);

  // ---- the frame ----------------------------------------------------------------------
  const back = el("button", { class: "icon-btn", type: "button", "aria-label": "All custom functions", title: "All custom functions", onclick: () => showList() }, icon("arrowLeft"));
  const title = el("h2", { tabindex: "-1" }, "Custom functions");
  const state = el("span", { class: "fn-state", role: "status" });
  const moreBtn = el("button", { class: "icon-btn", type: "button", "aria-label": "Function options", title: "More", "aria-haspopup": "menu", onclick: () => void more() }, icon("more"));
  const expandBtn = el("button", { class: "icon-btn", type: "button", onclick: () => { expanded = !expanded; applyWidth(); } });
  const closeBtn = el("button", { class: "icon-btn", type: "button", "aria-label": "Close custom functions", title: "Close (Esc)", onclick: () => controller.close() }, icon("x"));
  const divider = el("div", { class: "fn-divider", role: "separator", tabindex: "0", "aria-orientation": "vertical", "aria-label": "Resize custom functions", title: "Drag, or use the arrow keys, to resize" });
  const connNote = el("p", { class: "notice fn-access", role: "status" });
  const viewNote = el("p", { class: "notice fn-access", role: "note" });
  const listView = el("div", { class: "fn-list-view" });
  const editView = el("div", { class: "fn-edit-view" });
  const panel = el("aside", { class: "fn-panel", "aria-label": "Custom functions" }, divider,
    el("div", { class: "fn-panel-inner" },
      el("header", { class: "right-panel-head" }, back, title, state, el("div", { class: "spacer" }), moreBtn, expandBtn, closeBtn),
      connNote, viewNote, listView, editView));

  // ---- the list -----------------------------------------------------------------------
  const usedText = (u: FunctionUsage): string => {
    const parts = [u.cell_count ? plural(u.cell_count, "cell") : "", u.columns.length ? plural(u.columns.length, "Table column") : "", u.dependents.length ? plural(u.dependents.length, "other function") : ""].filter(Boolean);
    return parts.length ? `Used in ${parts.join(", ")}` : "Not used yet";
  };
  const signature = (name: string, args: string[]) => el("span", { class: "fn-sig" }, el("b", {}, name), `(${args.join(", ")})`);

  // A button that is drawn again while it is pressed never gets its click: the list waits.
  let pressed = false, old = false, over = 0;
  listView.addEventListener("pointerdown", () => {
    clearTimeout(over);
    pressed = true;
    const free = () => {
      for (const end of ["pointerup", "pointercancel"]) window.removeEventListener(end, free, true);
      // The click comes right after the pointer goes up.
      over = window.setTimeout(() => { pressed = false; if (old) redraw(); });
    };
    for (const end of ["pointerup", "pointercancel"]) window.addEventListener(end, free, true);
  });

  const drawList = () => {
    old = pressed;
    if (pressed) return;
    const why = blocked();
    const create = el("button", { class: "btn btn-small", type: "button", onclick: () => edit("", drafts.get("") ?? EMPTY) }, icon("plus"), "New function");
    disabledFor(create, viewOnly && VIEW_ONLY, "");
    if (!functions) {
      listView.replaceChildren(el("p", { class: "side-note", role: listError ? "alert" : "status" }, listError || "Reading the functions…"));
      return;
    }
    const pending = drafts.get("");
    const row = (key: string, name: string, args: string[], kind: FunctionKind, about: string, used: string, changed: boolean) =>
      el("li", {}, el("button", { class: "fn-item", type: "button", "data-name": key, onclick: () => edit(key) },
        signature(name, args), el("span", { class: "fn-lang" }, LANGUAGE[kind]),
        el("span", { class: "fn-about" }, about || "No description"),
        el("span", { class: "fn-used" }, changed ? el("em", {}, key ? "Changes not saved" : "Not saved") : null, used)));
    const rows = [
      ...(pending ? [row("", pending.name.toUpperCase() || "New function", argParts(pending.args), pending.kind, pending.documentation, "", true)] : []),
      ...[...functions].sort((a, b) => a.name.localeCompare(b.name)).map((f) => {
        const d = inUse(f), u = usage.get(f.name);
        return row(f.name, f.name, argumentsOf(d), d.kind, d.documentation, u ? usedText(u) : "", drafts.has(f.name));
      }),
    ];
    if (rows.length) {
      listView.replaceChildren(el("div", { class: "fn-list-head" }, el("span", {}, plural(functions.length, "function")), create), el("ul", { class: "fn-items", "aria-label": "Custom functions" }, ...rows));
      return;
    }
    const starter = (d: Draft) => {
      const no = d.kind === "sql" && !host.allowSql ? "SQL is off on this server." : d.kind === "python" && pythonOff ? "Python is not set up on this server." : "";
      const use = el("button", { class: "btn btn-small", type: "button", "aria-label": `Add ${d.name}`, onclick: () => edit("", d) }, "Add");
      disabledFor(use, no || why, "");
      return el("li", { class: "fn-starter" }, signature(d.name, argList(d.args)), el("span", { class: "fn-lang" }, LANGUAGE[d.kind]),
        el("span", { class: "fn-about" }, d.documentation), use, no ? el("span", { class: "fn-off" }, no) : null);
    };
    listView.replaceChildren(
      el("div", { class: "fn-empty" }, el("p", {}, "Write a calculation once, name it, and use it by name in this workbook."), create),
      viewOnly ? "" : el("section", { class: "side-section" }, el("h3", {}, "Start from an example"), el("ul", { class: "fn-starters" }, ...STARTERS.map(starter))));
  };

  /** Ask the server where each function is used; rows fill in as the answers come. */
  const readUsage = async () => {
    for (const f of functions ?? []) {
      if (!isOpen || connection !== "open") return;
      try { usage.set(f.name, await rpc.call("function_usage", { name: f.name })); } catch { usage.delete(f.name); }
    }
    redraw();
  };
  /** Redraw what is on screen, keeping the focus on the same function. */
  const redraw = () => {
    if (at !== null) { render(); return; }
    const held = document.activeElement instanceof HTMLElement && listView.contains(document.activeElement) ? document.activeElement.dataset.name : undefined;
    drawList();
    if (held !== undefined) listView.querySelector<HTMLElement>(`[data-name="${CSS.escape(held)}"]`)?.focus();
  };

  /** No operation says whether Python runs here: an empty function's check answers, or says why not. */
  const askPython = async () => {
    if (pythonAsked || blocked()) return;
    pythonAsked = true;
    try {
      await rpc.call("test_function", { definition: { name: "ALEPHGRID_CHECK", kind: "python", arguments: ["x"], source: "def alephgrid_check(x):\n    return x\n", documentation: "", tests: [], dependencies: {}, returns: "number" } });
      pythonOff = "";
    } catch (e) {
      if (e instanceof RpcError && e.code) { pythonAsked = false; return; }
      pythonOff = (e as Error).message;
    }
    redraw();
  };

  async function refresh(): Promise<void> {
    try { functions = await rpc.call("functions", {}); listError = ""; } catch (e) { listError = (e as Error).message; }
    // Deleted or renamed elsewhere: nothing to show, but what was typed stays as a new function.
    if (at && functions && !functions.some((f) => f.name === at)) {
      const d = drafts.get(at);
      drafts.delete(at);
      if (d) { drafts.set("", d); at = ""; } else at = null;
      show();
    }
    redraw();
    void readUsage();
  }

  const showList = () => {
    const from = at;
    at = null;
    show();
    render();
    drawList();
    void readUsage();
    (listView.querySelector<HTMLElement>(`[data-name="${CSS.escape(from ?? "")}"]`) ?? listView.querySelector<HTMLElement>("button:not(:disabled)") ?? title).focus();
  };

  // ---- the editor: function -------------------------------------------------------------
  const errors = new Map<Part, { control: HTMLElement; line: HTMLElement }>();
  const field = (part: Part | null, label: string, control: HTMLElement, ...rest: (HTMLElement | null)[]) => {
    const line = el("span", { class: "fn-problem-line", role: "alert" });
    if (part) errors.set(part, { control, line });
    return el("div", { class: "side-field" }, el("span", {}, label), control, part ? line : null, ...rest);
  };
  const name = el("input", { "aria-label": "Name", maxlength: 64, spellcheck: false, autocomplete: "off", placeholder: "MY_FUNCTION" });
  const nameHint = el("small", {}, "The name and the language stay as first saved.");
  const kind = selectBox({ "aria-label": "Language" }, el("option", { value: "formula" }, "Formula"),
    host.allowSql ? el("option", { value: "sql" }, "SQL") : null, el("option", { value: "python" }, "Python"));
  const args = el("input", { "aria-label": "Arguments", spellcheck: false, autocomplete: "off", placeholder: "net, rate" });
  const returns = selectBox({ "aria-label": "Returns" },
    el("option", { value: "number" }, "Number"), el("option", { value: "text" }, "Text"), el("option", { value: "boolean" }, "True or false"));
  const volatile = el("input", { type: "checkbox" });
  const documentation = el("textarea", { "aria-label": "Description", rows: 2, class: "prose", placeholder: "What it does, in one line" });
  const editor = codeEditor("Calculation", () => changed("source"));
  const source = editor.textarea;
  const sourceHint = el("small", {});
  const pythonNote = el("p", { class: "notice fn-off-note", role: "note", hidden: true });
  const pythonRow = el("div", { class: "fn-pair" }, field("returns", "Returns", returns),
    el("label", { class: "fn-check", title: "It reads the clock or chance. Its results are kept until the functions are computed again." }, volatile, "Result can change by itself"));

  const tryFields = el("div", { class: "fn-try-fields" });
  const tryBtn = el("button", { class: "btn", type: "button", onclick: () => void runTry() }, "Run");
  const cancelTry = el("button", { class: "btn", type: "button", hidden: true, onclick: () => cancelRun() }, "Cancel");
  const tryOut = el("div", { class: "fn-try-out", role: "status" });
  const useCode = el("code", { class: "side-formula" });
  const useNote = el("small", {});
  const copyBtn = el("button", { class: "btn btn-small", type: "button", onclick: async () => {
    try { await navigator.clipboard.writeText(useCode.textContent ?? ""); toast("Copied"); } catch { /* the text stays selectable */ }
  } }, "Copy");
  const columnBtn = el("button", { class: "btn btn-small", type: "button" }, "Add as a column…");
  const usedAt = el("section", { class: "side-section" });
  const functionTab = el("div", { class: "side-form" },
    el("section", { class: "side-section" },
      el("div", { class: "fn-pair fn-name-row" }, field("name", "Name", name), field("kind", "Language", kind)), nameHint,
      pythonNote,
      field("args", "Arguments", args, el("small", {}, "Names, with commas between them. A type is optional, as in net: number. Types are number, text, boolean and date.")),
      pythonRow,
      field(null, "Description", documentation),
      field("source", "Calculation", editor.box, sourceHint)),
    el("section", { class: "side-section" }, el("h3", {}, "Try it"), tryFields, tryOut),
    el("section", { class: "side-section" }, el("h3", {}, "Use it"), useCode, useNote, el("div", { class: "fn-buttons" }, copyBtn, columnBtn)),
    usedAt);

  // ---- the editor: tests ----------------------------------------------------------------
  const testRows = el("tbody");
  const testHead = el("tr");
  const testNotice = el("p", { class: "notice", role: "note", hidden: true });
  const addTest = el("button", { class: "btn btn-small", type: "button", onclick: () => {
    draft.tests.push({ arguments: argList(draft.args).map(() => ""), expected: "" });
    changed(null);
    renderTests();
    testRows.querySelector<HTMLInputElement>("tr:last-child input")?.focus();
  } }, "Add test");
  const testsBtn = el("button", { class: "btn btn-small", type: "button", onclick: () => void runTests() }, "Run tests");
  const cancelTests = el("button", { class: "btn btn-small", type: "button", hidden: true, onclick: () => cancelRun() }, "Cancel");
  const testsOut = el("div", { class: "fn-tests-out", role: "status" });
  const testsJson = el("textarea", { "aria-label": "Tests as JSON", rows: 5, spellcheck: false, class: "fn-code" });
  const jsonError = el("p", { class: "dialog-error", role: "alert" });
  const jsonApply = el("button", { class: "btn btn-small", type: "button", onclick: () => {
    try {
      const v: unknown = JSON.parse(testsJson.value);
      if (!Array.isArray(v) || !v.every((t) => t && Array.isArray(t.arguments) && t.arguments.every(isTestValue) && isTestValue(t.expected))) {
        throw new Error(`Expected a list of { "arguments": […], "expected": … } where each value is text or {"type":"blank"}, {"type":"text","value":"…"} or {"type":"error","value":"${TEST_ERRORS[0]}"}.`);
      }
      draft.tests = v as FunctionTest[]; jsonError.textContent = ""; changed(null); renderTests();
    } catch (e) { jsonError.textContent = (e as Error).message; }
  } }, "Use this JSON");
  const testsTab = el("div", { class: "side-form" },
    el("section", { class: "side-section" },
      el("p", { class: "side-note" }, "Tests run before every save. A save waits until all of them pass."),
      testNotice,
      el("div", { class: "fn-tests-scroll" }, el("table", { class: "fn-tests", "aria-label": "Tests" }, el("thead", {}, testHead), testRows)),
      el("div", { class: "fn-buttons" }, addTest, testsBtn, cancelTests), testsOut),
    el("details", { class: "fn-advanced" }, el("summary", {}, "Tests as JSON"), testsJson, el("div", { class: "fn-buttons" }, jsonApply), jsonError));

  // ---- the editor: versions -------------------------------------------------------------
  const versionList = el("ol", { class: "fn-versions", "aria-label": "Saved versions" });
  const dependencies = el("textarea", { "aria-label": "Versions of the functions it calls (JSON)", rows: 2, spellcheck: false, class: "fn-code" });
  const pins = el("textarea", { "aria-label": "Versions in use (JSON)", rows: 4, spellcheck: false, class: "fn-code" });
  const pinMap = el("button", { class: "btn btn-small", type: "button", onclick: () => void act(async () => {
    let map: Record<string, number>;
    try { map = JSON.parse(pins.value); } catch { throw new Error("The list of versions is not valid JSON."); }
    await rpc.call("pin_functions", { pins: map });
    toast("The versions are in use", "success");
    await refresh();
    host.changed();
  }) }, "Use these versions");
  const versionsTab = el("div", { class: "side-form" }, versionList,
    el("details", { class: "fn-advanced" }, el("summary", {}, "Functions that call each other"),
      field(null, "Versions of the functions it calls (JSON)", dependencies),
      field(null, "Versions in use, changed together (JSON)", pins),
      el("div", { class: "fn-buttons" }, pinMap)));

  // ---- the editor: tabs and foot ----------------------------------------------------------
  const TABS = ["Function", "Tests", "Versions"] as const;
  const bodies = [functionTab, testsTab, versionsTab].map((b, i) => el("div", { class: "fn-tab-body", role: "tabpanel", id: `fn-panel-${TABS[i]}`, "aria-labelledby": `fn-tab-${TABS[i]}` }, b));
  const counts = TABS.map(() => el("span", { class: "fn-tab-count" }));
  const tabs = TABS.map((t, i) => el("button", { type: "button", role: "tab", class: "fn-tab", id: `fn-tab-${t}`, "aria-controls": `fn-panel-${t}`, onclick: () => showTab(i) }, t, counts[i]));
  let tab = 0;
  function showTab(i: number, focus = false): void {
    tab = i;
    tabs.forEach((t, j) => { t.setAttribute("aria-selected", String(i === j)); t.tabIndex = i === j ? 0 : -1; });
    bodies.forEach((b, j) => { b.hidden = i !== j; });
    if (focus) tabs[i].focus();
    if (i === 1) renderTests();
    if (i === 2) renderVersions();
  }
  const tabList = el("div", { role: "tablist", class: "fn-tabs", "aria-label": "Parts of the function" }, ...tabs);
  tabList.addEventListener("keydown", (e) => {
    const shownTabs = tabs.filter((t) => !t.hidden).length;
    const to = { ArrowRight: (tab + 1) % shownTabs, ArrowLeft: (tab - 1 + shownTabs) % shownTabs, Home: 0, End: shownTabs - 1 }[e.key];
    if (to !== undefined) { e.preventDefault(); showTab(to, true); }
  });
  const saveBtn = el("button", { class: "btn btn-primary", type: "button", onclick: () => void save() }, "Save");
  const discard = el("button", { class: "btn", type: "button", onclick: () => {
    const f = saved();
    drafts.delete(at ?? "");
    if (f) edit(f.name); else showList();
  } }, "Discard");
  /** A refusal that is not about one field. */
  const footError = el("p", { class: "dialog-error", role: "alert" });
  const footNote = el("span", { class: "fn-foot-note" });
  editView.append(tabList, ...bodies, el("footer", { class: "fn-foot" }, footError, el("div", { class: "fn-buttons" }, footNote, discard, saveBtn)));

  // ---- the draft --------------------------------------------------------------------------
  const definition = (tests = draft.tests): FunctionDefinition => {
    let deps: Record<string, number>;
    try { deps = JSON.parse(draft.dependencies || "{}"); } catch { throw new Error("The versions of the functions it calls are not valid JSON (Versions)."); }
    const d: FunctionDefinition = { name: draft.name, kind: draft.kind, arguments: argList(draft.args), source: draft.source, documentation: draft.documentation, tests, dependencies: deps };
    const types = argTypes(draft.args), wrong = types?.find((t) => !ARGUMENT_TYPES.includes(t as ArgumentType));
    if (wrong !== undefined) throw new Error(`An argument's type is number, text, boolean or date, not "${wrong}".`);
    if (types) d.argument_types = types as ArgumentType[];
    if (d.kind === "python") { d.returns = draft.returns; d.volatile = draft.volatile; d.dependencies = {}; }
    return d;
  };
  const key = (): string => normalize({ ...definitionSafe(), dependencies: {} });
  const definitionSafe = (): FunctionDefinition => { try { return definition(); } catch { return { ...definitionWithout() }; } };
  const definitionWithout = (): FunctionDefinition => ({ name: draft.name, kind: draft.kind, arguments: argList(draft.args), source: draft.source, documentation: draft.documentation, tests: draft.tests, dependencies: {}, returns: draft.returns, volatile: draft.volatile });
  /** The version with exactly this text, if one was saved. */
  const match = () => { const now = key(); return saved()?.versions.find((v) => normalize(v.definition) === now); };

  /** The person edited `part`: its complaint goes, and what was run no longer counts. */
  function changed(part: Part | null): void {
    draft = { ...draft, name: name.value.trim(), args: args.value, source: source.value, documentation: documentation.value, returns: returns.value as Draft["returns"], volatile: volatile.checked, dependencies: dependencies.value };
    if (part) complain(part, "");
    footError.textContent = "";
    if (part && !running) tried = null;
    if (saved() && match()?.version === saved()!.pinned) drafts.delete(at!);
    else if (at !== null) drafts.set(at, draft);
    render();
  }
  const complain = (part: Part, message: string) => {
    const { control, line } = errors.get(part)!;
    line.textContent = message;
    markInvalid(control, false);
    if (part === "source") editor.setRefused(!!message);
    if (message) { line.id ||= `fn-error-${part}`; control.setAttribute("aria-invalid", "true"); control.setAttribute("aria-describedby", line.id); }
  };
  const clearComplaints = () => { for (const part of errors.keys()) complain(part, ""); footError.textContent = ""; };

  /** What can be seen to be wrong before asking the server. */
  const check = (): boolean => {
    clearComplaints();
    const found: [Part, string][] = [];
    const names = argList(draft.args), upper = names.map((n) => n.toUpperCase());
    const plain = (n: string) => /^[A-Za-z][A-Za-z0-9_]*$/.test(n);
    if (!saved()) {
      if (!draft.name) found.push(["name", "Give the function a name."]);
      else if (!plain(draft.name)) found.push(["name", "Use letters, numbers and underscores, and start with a letter."]);
      else if (/^rf_/i.test(draft.name)) found.push(["name", "Names cannot start with rf_."]);
      else if (/^[A-Za-z]{1,3}\d+$/.test(draft.name)) found.push(["name", "That is a cell address. Choose another name."]);
      else if (functions?.some((f) => f.name === draft.name.toUpperCase())) found.push(["name", `There is already a function called ${draft.name.toUpperCase()}.`]);
    }
    const wrong = names.find((n) => !plain(n));
    const twice = names.find((n, i) => upper.indexOf(n.toUpperCase()) !== i);
    if (!names.length) found.push(["args", "Name at least one argument."]);
    else if (names.length > 16) found.push(["args", "A function takes at most 16 arguments."]);
    else if (wrong) found.push(["args", `“${wrong}”: use letters, numbers and underscores, and start with a letter.`]);
    else if (twice) found.push(["args", `“${twice}” is there twice.`]);
    if (!draft.source.trim()) found.push(["source", "Write the calculation."]);
    for (const [part, message] of found) complain(part, message);
    if (!found.length) return true;
    showTab(0);
    errors.get(found[0][0])!.control.focus();
    if (found[0][0] === "source") source.focus();
    return false;
  };

  /** The server's words for a formula that a custom function cannot hold, as a person would say it. */
  const plainly = (message: string): string => {
    const no = /([A-Z][A-Z0-9_.]*) is not supported in bounded formula functions/.exec(message);
    return no ? `${no[1]} cannot be used inside a custom function yet. Use it in a cell.` : message.replace(/\bbounded formula functions\b/g, "custom functions");
  };
  /** The field a refusal of the server is about. */
  const partOf = (message: string): Part | null =>
    /tests? (failed|were cancelled)|time limit|limit reached|not connected|connection lost|unknown (function|version)|dependen|valid JSON|invalid test/i.test(message) ? null
    : /^invalid or duplicate argument|^An argument's type/.test(message) ? "args"
    : /function name|^name conflicts|^Name: /i.test(message) ? "name"
    : /declares what it returns/.test(message) ? "returns"
    : /execution engine|Python runtime|turned off|disabled/i.test(message) ? "kind" : "source";
  const refused = (e: unknown) => {
    const message = plainly(String((e as Error).message ?? e));
    const part = e instanceof RpcError && e.code && e.code !== "conflict" ? null : partOf(message);
    if (/tests failed/.test(message)) { showTab(1); void runTests().then(() => { footError.textContent = "Not saved: a test fails."; }); return; }
    if (!part) { footError.textContent = `Not saved: ${message}`; return; }
    showTab(0);
    complain(part, message);
    if (part === "source") source.focus(); else errors.get(part)!.control.focus();
    errors.get(part)!.line.scrollIntoView({ block: "nearest" });
  };

  /** Run something that changes the workbook, once at a time; a refusal shows at the foot. */
  const act = async (work: () => Promise<void>, button?: HTMLButtonElement) => {
    if (running || blocked()) return;
    running = "save";
    const restore = button ? busy(button) : null;
    render();
    let failed: unknown = null;
    try { await work(); } catch (e) { failed = e; }
    running = null;
    restore?.();
    render();
    if (failed) refused(failed);
  };

  const save = async () => {
    if (viewOnly || !check()) return;
    await act(async () => {
      const before = saved(), same = match();
      let f = before, version = same?.version;
      if (!f || version === undefined) {
        f = await rpc.call("publish_function", { definition: definition() });
        version = f.versions[f.versions.length - 1].version;
      }
      // What was typed is on the server from here on.
      drafts.delete(at ?? "");
      at = f.name;
      let note = "";
      if (f.pinned !== version) {
        try { await rpc.call("pin_functions", { pins: { [f.name]: version } }); }
        catch (e) { note = `Saved as version ${version}, but the workbook still uses version ${f.pinned}: ${(e as Error).message}`; }
      }
      const { tries } = draft;
      await refresh();
      const now = saved();
      if (now) { fill(draftOf(now, version)); draft.tries = tries; }
      show();
      host.changed();
      footError.textContent = note;
      if (!note) toast(before ? `Saved ${f.name}, version ${version}` : `Saved ${f.name}`, "success");
    }, saveBtn);
  };

  const cancelRun = () => {
    if (runId === null || cancelling) return;
    cancelling = true;
    render();
    rpc.cancel(runId).catch(() => { cancelling = false; render(); });
  };
  /** Run `tests` on the draft; nothing is saved. */
  const run = async (what: "try" | "tests", tests: FunctionTest[]): Promise<{ list?: FunctionTestResult[]; error?: string; cancelled?: boolean }> => {
    running = what;
    render();
    try {
      return { list: await rpc.request("test_function", { definition: definition(tests) }, { onSent: (id) => { runId = id; } }) };
    } catch (e) {
      return e instanceof RpcError && e.code === "cancelled" ? { cancelled: true } : { error: plainly((e as Error).message) };
    } finally { running = null; cancelling = false; runId = null; }
  };
  const runTry = async () => {
    if (running || blocked() || !check()) return;
    tried = null;
    const now = key();
    const out = await run("try", [{ arguments: argList(draft.args).map((_, i) => draft.tries[i] ?? ""), expected: "" }]);
    // Edited meanwhile: the answer is about another text.
    if (now === key()) tried = { ...out, result: out.list?.[0] };
    render();
  };
  const runTests = async () => {
    if (running || blocked() || !check()) return;
    const now = key(), n = argList(draft.args).length;
    const wrong = draft.tests.findIndex((t) => t.arguments.length !== n);
    if (wrong >= 0) { tested = { key: now, list: [], error: `Test ${wrong + 1} has ${plural(draft.tests[wrong].arguments.length, "value")} but the function takes ${n}.` }; render(); renderTests(); return; }
    const out = await run("tests", draft.tests);
    tested = { key: now, list: out.list ?? [], error: out.error, cancelled: out.cancelled };
    render();
    renderTests();
  };

  // ---- drawing the editor -------------------------------------------------------------------
  function fill(d: Draft): void {
    draft = copyOf(d);
    impactFor = null; tried = null; tested = null;
    clearComplaints();
    name.value = d.name; kind.value = d.kind; args.value = d.args; editor.setValue(d.source); documentation.value = d.documentation;
    returns.value = d.returns; volatile.checked = d.volatile; dependencies.value = d.dependencies;
  }

  function edit(target: string, d?: Draft): void {
    at = target;
    const f = saved();
    fill(d ?? drafts.get(target) ?? (f ? draftOf(f) : EMPTY));
    // An example is a draft at once: going back to the list keeps it.
    if (!f && d && d !== EMPTY) drafts.set("", draft);
    show();
    showTab(0);
    render();
    bodies[0].scrollTop = 0;
    if (f || viewOnly) title.focus(); else name.focus();
  }

  /** The list or the editor. */
  function show(): void {
    const list = at === null;
    listView.hidden = !list; editView.hidden = list;
    back.hidden = list;
    if (isOpen) panel.style.flexBasis = `${list && !expanded ? MIN_WIDTH : expanded ? maxWidth() : Math.min(maxWidth(), Math.max(MIN_WIDTH, width))}px`;
    title.classList.toggle("fn-title-name", !!saved());
  }

  const callOf = (values: string[]) => `${draft.name.toUpperCase() || "NAME"}(${values.join(", ")})`;
  /** The call for a Table column: a column with an argument's name, or the argument to replace. */
  const columnCall = (columns: string[]) => callOf(argList(draft.args).map((a) => `[${columns.find((c) => c.toLowerCase() === a.toLowerCase()) ?? a}]`));

  function render(): void {
    const list = at === null;
    title.textContent = list ? "Custom functions" : saved() ? at! : "New function";
    const same = list ? undefined : match(), f = saved(), names = argList(draft.args), why = blocked();
    state.hidden = moreBtn.hidden = !f;
    const [label, tone] = !same ? ["Changes not saved", "draft"] : same.version === f?.pinned ? ["Saved", "published"] : [`Version ${same.version}, not in use`, "draft"];
    if (f && state.textContent !== label) state.textContent = label;
    state.dataset.state = tone;
    connNote.textContent = connection === "open" ? "" : `${connection === "paused" ? "This workbook is paused." : "Connection lost: reconnecting…"} What you typed is kept. Run and Save come back with the connection.`;
    viewNote.textContent = viewOnly ? "View only: you can read this workbook's functions, not change or run them." : "";
    expandBtn.replaceChildren(icon(expanded ? "restore" : "maximize"));
    expandBtn.setAttribute("aria-label", expanded ? "Make narrower" : "Make wider");
    expandBtn.title = expanded ? "Make narrower" : "Make wider";
    if (list) return;

    // The parts that depend on the language.
    const python = draft.kind === "python", off = python ? pythonOff : "";
    pythonRow.hidden = !python;
    pythonNote.hidden = !off;
    if (off) pythonNote.replaceChildren("Python is not set up on this server. The person who runs it can turn it on: ", el("code", {}, "alephgrid python-runtime create"), ", then start Alephgrid with ", el("code", {}, "--python-runtime"), ".");
    nameHint.hidden = !f;
    sourceHint.textContent = python ? `Python with a function named ${draft.name.toLowerCase() || "as above, in small letters"}. It runs without network or files.`
      : draft.kind === "sql" ? "One SQL expression over the arguments. Use CAST(net AS DOUBLE) to calculate with a value."
      : "A formula over the arguments, without the = sign.";
    editor.setLanguage(draft.kind, new Set(names.map((n) => n.toUpperCase())));

    // Try it.
    if (tryFields.childElementCount !== names.length + 1 || [...tryFields.querySelectorAll("input")].some((x, i) => x.getAttribute("aria-label") !== `Try with ${names[i]}`)) {
      tryFields.replaceChildren(...names.map((n, i) => {
        const input = el("input", { "aria-label": `Try with ${n}`, value: draft.tries[i] ?? "", spellcheck: false, autocomplete: "off" });
        input.addEventListener("input", () => { draft.tries[i] = input.value; tried = null; renderTried(); });
        input.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.metaKey && !e.ctrlKey && !e.isComposing) { e.preventDefault(); void runTry(); } });
        return el("label", { class: "side-field" }, el("span", {}, n), input);
      }), el("div", { class: "fn-try-run" }, tryBtn, cancelTry));
    }
    for (const [i, x] of [...tryFields.querySelectorAll("input")].entries()) if (document.activeElement !== x) x.value = draft.tries[i] ?? "";
    renderTried();
    const line = tried ? lineOf(tried.error ?? tried.result?.message) : null;
    const reported: Problem[] = line ? [{ line, message: (tried!.error ?? tried!.result!.message)! }] : [];
    if (tested && tested.key === key()) tested.list.forEach((t, i) => { const at = lineOf(t.message); if (at && t.message) reported.push({ line: at, message: `test ${i + 1}: ${t.message}` }); });
    editor.setReported(reported);

    // Use it.
    const cells = names.map((_, i) => `${String.fromCharCode(65 + i)}2`);
    useCode.textContent = `=${callOf(cells)}`;
    useNote.textContent = python ? "Type it in a cell, or make it a column of a Table."
      : draft.kind === "formula" ? "Type it in a cell, or in the formula of a Table column." : "Type it in a cell, in the formula of a Table column, or in a SQL query.";
    const add = draft.kind === "formula" ? null : host.addColumn(columnCall);
    columnBtn.hidden = !add || viewOnly;
    columnBtn.onclick = add;
    disabledFor(columnBtn, (!f || !!drafts.get(f.name)) && "Save it first", "");
    const u = f && usage.get(f.name);
    usedAt.hidden = !u;
    if (u) {
      const places = [...u.cells.slice(0, 8).map((c) => `${c.sheet}!${c.cell}`), ...u.columns.map((c) => `${c.table}[${c.column}]`), ...u.dependents.map((d) => d.name)];
      const rest = u.cell_count - Math.min(8, u.cells.length);
      usedAt.replaceChildren(el("h3", {}, usedText(u)), places.length ? el("p", { class: "fn-places" }, places.join(", "), rest > 0 ? ` and ${rest} more` : "") : "");
      usedAt.hidden = !places.length;
    }

    counts[1].textContent = draft.tests.length ? String(draft.tests.length) : "";
    counts[2].textContent = f ? String(f.versions.length) : "";
    tabs[2].hidden = !f;
    if (!f && tab === 2) showTab(0);
    if (tab === 1) renderTests();
    if (tab === 2) renderVersions();

    // What cannot start now says why.
    const dirty = !same || same.version !== f?.pinned;
    for (const b of [tryBtn, testsBtn]) disabledFor(b, why || off || (running === "save" && "Saving"), "⌘↵ or Ctrl+Enter");
    tryBtn.hidden = running === "try"; cancelTry.hidden = running !== "try"; cancelTry.disabled = cancelling;
    testsBtn.hidden = running === "tests"; cancelTests.hidden = running !== "tests"; cancelTests.disabled = cancelling;
    disabledFor(saveBtn, why || off || (!dirty && "Nothing to save") || (!!running && "Wait for the run to end"), "⌘S or Ctrl+S");
    saveBtn.hidden = viewOnly;
    discard.hidden = viewOnly || (!drafts.has(at ?? "") && !(f && dirty));
    footNote.textContent = f && dirty && u && (u.cell_count || u.columns.length) ? `Saving recalculates ${[u.cell_count ? plural(u.cell_count, "cell") : "", u.columns.length ? plural(u.columns.length, "column") : ""].filter(Boolean).join(" and ")}.` : "";
    for (const x of [name, args, documentation, dependencies, pins, testsJson, source]) x.readOnly = viewOnly;
    name.readOnly = viewOnly || !!f;
    kind.disabled = viewOnly || !!f;
    returns.disabled = volatile.disabled = viewOnly;
    disabledFor(addTest, viewOnly && VIEW_ONLY, "");
    disabledFor(jsonApply, viewOnly && VIEW_ONLY, "");
    disabledFor(pinMap, why, "");
  }

  const renderTried = () => {
    const r = tried?.result;
    tryOut.dataset.state = tried?.error || r?.kind === "error" ? "error" : r ? "ok" : "";
    tryOut.replaceChildren(...(running === "try" ? [cancelling ? "Cancelling…" : "Running…"]
      : !tried ? [el("span", { class: "fn-try-hint" }, "Nothing is saved and no cell changes.")]
      : tried.cancelled ? ["Cancelled"]
      : tried.error ? [el("pre", {}, tried.error)]
      : r ? [el("output", {}, r.kind === "blank" ? "(blank)" : r.actual === "" ? "(empty text)" : r.actual), el("span", { class: "fn-kind" }, KIND[r.kind]),
        r.kind !== "error" && !viewOnly ? el("button", { class: "btn btn-small btn-ghost", type: "button", onclick: keepTest }, "Keep as a test") : "",
        r.message ? el("pre", {}, r.message) : ""] : []));
  };
  const KIND: Record<FunctionTestResult["kind"], string> = { blank: "", number: "number", text: "text", boolean: "true or false", error: "error", other: "" };
  const keepTest = () => {
    const r = tried?.result;
    if (!r) return;
    draft.tests.push({ arguments: argList(draft.args).map((_, i) => draft.tries[i] ?? ""), expected: r.kind === "blank" ? { type: "blank" } : r.actual === "" ? { type: "text", value: "" } : r.actual });
    changed(null);
    toast(`Kept as test ${draft.tests.length}`, "success");
  };

  const renderTests = () => {
    const names = argList(draft.args);
    testHead.replaceChildren(el("th", { scope: "col" }, "#"), ...names.map((a) => el("th", { scope: "col" }, a)),
      el("th", { scope: "col" }, "Expected"), el("th", { scope: "col" }, "Result"), el("th", { scope: "col" }, el("span", { class: "sr-only" }, "Remove")));
    const now = key(), current = tested?.key === now ? tested : null;
    const ran = current && !current.error && !current.cancelled ? current.list : null;
    const failed = ran?.filter((t) => !t.passed).length ?? 0;
    testsOut.dataset.state = current?.error || failed ? "error" : ran?.length ? "ok" : "";
    testsOut.textContent = running === "tests" ? (cancelling ? "Cancelling…" : "Running…") : !tested ? "" : !current ? "Changed since the last run." : current.cancelled ? "Cancelled. The server stopped the run."
      : current.error ? current.error : !ran?.length ? "" : failed ? `${failed} of ${ran.length} failed` : `${ran.length === 1 ? "The test" : `All ${ran.length} tests`} passed`;
    const mismatch = draft.tests.filter((t) => t.arguments.length !== names.length).length;
    testNotice.hidden = !mismatch;
    testNotice.replaceChildren(`${plural(mismatch, "test")} ${mismatch === 1 ? "does" : "do"} not match the ${plural(names.length, "argument")}. `,
      el("button", { class: "btn btn-small", type: "button", disabled: viewOnly, title: viewOnly ? VIEW_ONLY : "", onclick: () => {
        draft.tests = draft.tests.map((t) => ({ ...t, arguments: names.map((_, i) => t.arguments[i] ?? "") }));
        changed(null); renderTests();
      } }, "Match the arguments"));
    // Rows are rebuilt on edits: keep focus and caret on the same field.
    const active = document.activeElement instanceof HTMLElement && testRows.contains(document.activeElement) ? document.activeElement : null;
    const focusLabel = active?.getAttribute("aria-label");
    const caret = active instanceof HTMLInputElement ? [active.selectionStart, active.selectionEnd] : null;
    const typeNames: [ValueType, string][] = [["entered", "As typed"], ["text", "Text"], ["blank", "Blank"], ["error", "Error"]];
    /** A test value: its type (as typed, exact text, blank cell, error value) and its text. */
    const valueCell = (label: string, v: TestValue, set: (v: TestValue) => void) => {
      const type = typeOf(v);
      const typeSelect = selectBox({ "aria-label": `${label} type`, class: "fn-type", disabled: viewOnly, title: "As typed: read like a cell entry. Text: exactly this text. Blank: an empty cell. Error: an error value." },
        ...typeNames.map(([value, text]) => el("option", { value }, text)));
      typeSelect.value = type;
      typeSelect.addEventListener("change", () => { set(asType(v, typeSelect.value as ValueType)); changed(null); });
      let control: HTMLElement;
      if (type === "error") {
        const codes = selectBox({ "aria-label": label, disabled: viewOnly }, ...TEST_ERRORS.map((c) => el("option", { value: c }, c)));
        codes.value = shown(v);
        codes.addEventListener("change", () => { set({ type: "error", value: codes.value }); changed(null); });
        control = codes;
      } else {
        const input = el("input", { "aria-label": label, value: shown(v), spellcheck: false, disabled: type === "blank", readOnly: viewOnly,
          placeholder: type === "blank" ? "blank cell" : type === "text" ? "empty text" : "" });
        input.addEventListener("input", () => { set(type === "text" ? { type: "text", value: input.value } : input.value); changed(null); });
        control = input;
      }
      return el("td", { class: `fn-value fn-value-${type}` }, control, typeSelect);
    };
    testRows.replaceChildren(...draft.tests.map((t, i) => {
      const r = ran?.[i];
      return el("tr", { class: r ? (r.passed ? "pass" : "fail") : "" },
        el("th", { scope: "row" }, String(i + 1)),
        ...names.map((a, j) => valueCell(`Test ${i + 1} ${a}`, t.arguments[j] ?? "", (v) => { t.arguments[j] = v; })),
        valueCell(`Test ${i + 1} expected`, t.expected, (v) => { t.expected = v; }),
        el("td", { class: "fn-actual", title: r?.message ?? "" }, r ? el("span", {}, icon(r.passed ? "check" : "x", 14), el("span", { class: "sr-only" }, r.passed ? "Passed: " : "Failed: "), described(r.actual, r.kind)) : null),
        el("td", {}, el("button", { class: "icon-btn small", type: "button", "aria-label": `Remove test ${i + 1}`, disabled: viewOnly, title: viewOnly ? VIEW_ONLY : "Remove", onclick: () => { draft.tests.splice(i, 1); changed(null); addTest.focus(); } }, icon("x"))));
    }));
    if (!draft.tests.length) testRows.append(el("tr", {}, el("td", { colspan: String(names.length + 4), class: "fn-none" }, "No tests yet.")));
    if (focusLabel) {
      const again = [...testRows.querySelectorAll<HTMLElement>("[aria-label]")].find((x) => x.getAttribute("aria-label") === focusLabel);
      again?.focus();
      if (again instanceof HTMLInputElement && caret) again.setSelectionRange(caret[0], caret[1]);
    }
    if (document.activeElement !== testsJson) testsJson.value = JSON.stringify(draft.tests, null, 2);
  };

  const renderVersions = () => {
    const f = saved();
    if (!f) return;
    const showing = match()?.version;
    versionList.replaceChildren(...[...f.versions].reverse().map((v) => {
      const active = v.version === f.pinned;
      return el("li", { class: active ? "active" : "" },
        el("div", { class: "fn-version-row" },
          el("span", { class: "fn-version-name" }, `Version ${v.version}`), active ? el("span", { class: "fn-badge" }, "in use") : null,
          v.runtime ? el("span", { class: "fn-runtime" }, `Python ${v.runtime.version}`) : null, el("div", { class: "spacer" }),
          v.version === showing ? el("span", { class: "fn-runtime" }, "Shown") : el("button", { class: "btn btn-small", type: "button", "aria-label": `Open version ${v.version}`, onclick: () => {
            // What was typed would be lost: it can be found again only as the draft.
            if (drafts.has(f.name) && !match()) { footError.textContent = "Save or discard your changes first."; return; }
            drafts.delete(f.name); fill(draftOf(f, v.version)); render(); showTab(0);
          } }, "Open"),
          active || viewOnly || impactFor?.version === v.version ? null : el("button", { class: "btn btn-small", type: "button", "aria-label": `Use version ${v.version}`, disabled: !!blocked(), title: blocked() || "",
            "aria-expanded": "false", onclick: () => void showImpact(f, v.version) }, "Use this")),
        impactFor?.version === v.version && !active ? impactBox(f, v.version) : null);
    }));
    if (document.activeElement !== pins) pins.value = JSON.stringify(Object.fromEntries((functions ?? []).map((x) => [x.name, x.pinned])), null, 2);
  };

  /** What using `version` changes, before anything changes. */
  const showImpact = async (f: WorkbookFunction, version: number) => {
    impactFor = { version, usage: null };
    renderVersions();
    try {
      const u = await rpc.call("function_usage", { name: f.name });
      if (impactFor?.version === version) impactFor = { version, usage: u };
    } catch (e) {
      if (impactFor?.version === version) impactFor = { version, usage: null, error: (e as Error).message };
    }
    renderVersions();
    versionList.querySelector<HTMLButtonElement>(".fn-impact .btn-primary")?.focus();
  };
  const impactBox = (f: WorkbookFunction, version: number) => {
    const u = impactFor?.usage, target = f.versions.find((x) => x.version === version);
    const lines: HTMLElement[] = [];
    if (impactFor?.error) lines.push(el("p", { class: "dialog-error" }, `Could not find where ${f.name} is used: ${impactFor.error}`));
    else if (!u) lines.push(el("p", {}, `Finding where ${f.name} is used…`));
    else {
      const cells = u.cells.slice(0, 8).map((c) => `${c.sheet}!${c.cell}`), rest = u.cell_count - cells.length;
      if (u.cell_count) lines.push(el("p", {}, `Recalculates ${plural(u.cell_count, "cell")}: `, el("span", { class: "fn-places" }, cells.join(", ")), rest > 0 ? ` and ${rest} more` : ""));
      if (u.columns.length) lines.push(el("p", {}, `Recalculates ${plural(u.columns.length, "Table column")}: `, el("span", { class: "fn-places" }, u.columns.map((c) => `${c.table}[${c.column}]`).join(", "))));
      if (!u.cell_count && !u.columns.length) lines.push(el("p", {}, "No cell or Table column uses it yet."));
      // A Python version computes only in the runtime it was saved with.
      if (u.python_unavailable) lines.push(el("p", { class: "notice" }, `Python functions cannot run in this workbook now: ${u.python_unavailable}. Results already worked out still show.`));
      else if (target?.runtime && target.runtime.id !== u.runtime?.id) lines.push(el("p", { class: "notice" },
        `Version ${version} was saved with Python ${target.runtime.version} (${target.runtime.id.slice(0, 12)}); this server has ${u.runtime ? `Python ${u.runtime.version} (${u.runtime.id.slice(0, 12)})` : "no Python runtime"}. Its cells would show #NAME? here.`));
      for (const d of u.dependents.filter((d) => d.uses !== version)) {
        lines.push(el("p", { class: "notice" }, `${d.name} version ${d.version} calls version ${d.uses} of ${f.name}, so the server refuses this change alone. Save ${d.name} against version ${version} and change both together, below.`));
      }
    }
    const confirm = el("button", { class: "btn btn-primary btn-small", type: "button", disabled: (!u && !impactFor?.error) || !!blocked() || !!running, title: blocked() || "", onclick: () => void act(async () => {
      await rpc.call("pin_functions", { pins: { [f.name]: version } });
      impactFor = null;
      toast(`${f.name} uses version ${version} now`, "success");
      await refresh();
      if (!drafts.has(f.name)) { const now = saved(); if (now) fill(draftOf(now)); }
      host.changed();
    }) }, `Use version ${version}`);
    const cancel = el("button", { class: "btn btn-small", type: "button", onclick: () => { impactFor = null; renderVersions(); versionList.querySelector<HTMLButtonElement>(`[aria-label="Use version ${version}"]`)?.focus(); } }, "Cancel");
    return el("div", { class: "fn-impact", role: "group", "aria-label": `Use ${f.name} version ${version}` }, ...lines, el("div", { class: "fn-buttons" }, confirm, cancel));
  };

  // ---- rename and delete ------------------------------------------------------------------
  /** Operations an older server may not have. */
  const later = rpc.call.bind(rpc) as unknown as (op: string, params: Record<string, unknown>) => Promise<unknown>;
  let offers: Promise<Record<"delete_function" | "rename_function", boolean>> | null = null;
  /** Which of them this server knows. No function has an empty name, so asking changes nothing. */
  const ask = () => (offers ??= (async () => {
    const has = async (op: string, params: Record<string, unknown>) => {
      try { await later(op, params); return true; } catch (e) {
        if (e instanceof RpcError && e.code === "unavailable") offers = null;
        return !/unknown variant/.test((e as Error).message) && !(e instanceof RpcError && (e.code === "unavailable" || e.code === "forbidden"));
      }
    };
    return { delete_function: await has("delete_function", { name: "" }), rename_function: await has("rename_function", { name: "", new_name: "" }) };
  })());
  const more = async () => {
    const f = saved();
    if (!f) return;
    const why = blocked();
    const has = why ? { delete_function: false, rename_function: false } : await ask();
    if (saved() !== f || !isOpen) return;
    const r = moreBtn.getBoundingClientRect();
    showMenu([
      { label: "Make a copy", disabled: why, action: () => {
        const taken = (n: string) => functions?.some((x) => x.name === n);
        let n = 2;
        while (taken(`${f.name}_${n}`)) n++;
        const copy = copyOf(draft), next = `${f.name}_${n}`;
        // Python's def carries the name.
        if (copy.kind === "python") copy.source = copy.source.replace(new RegExp(`^def ${f.name.toLowerCase()}\\(`, "m"), `def ${next.toLowerCase()}(`);
        edit("", { ...copy, name: next });
      } },
      // What this server cannot do is not offered.
      ...(why || has.rename_function ? [{ label: "Rename…", disabled: why, action: () => void rename(f) }] : []),
      ...(why || has.delete_function ? ["sep" as const, { label: "Delete…", danger: true, disabled: why, action: () => void remove(f) }] : []),
    ], r.right - 220, r.bottom + 4, { label: "Function options", above: r.top - 4 });
  };
  const rename = async (f: WorkbookFunction) => {
    const v = await formDialog(`Rename ${f.name}`, [{ name: "name", label: "Name", value: f.name, hint: "A function in use cannot be renamed. Change what calls it first." }], "Rename",
      (x) => refusal(() => later("rename_function", { name: f.name, new_name: x.name.trim() })));
    if (!v) return;
    drafts.delete(f.name);
    at = v.name.trim().toUpperCase();
    await refresh();
    const now = saved();
    if (now) edit(now.name);
    host.changed();
  };
  const remove = async (f: WorkbookFunction) => {
    let uses = "";
    try {
      const u = await rpc.call("function_usage", { name: f.name });
      const parts = [u.cell_count ? plural(u.cell_count, "cell") : "", u.columns.length ? plural(u.columns.length, "Table column") : ""].filter(Boolean);
      uses = parts.length ? `${parts.join(" and ")} use${u.cell_count + u.columns.length === 1 ? "s" : ""} it. Change that first: a function in use cannot be deleted.` : "No cell or Table column uses it. All its versions go, and this cannot be undone.";
    } catch { uses = "The server could not say where it is used."; }
    if (!(await confirmDialog(`Delete ${f.name}?`, uses, "Delete", () => later("delete_function", { name: f.name })))) return;
    drafts.delete(f.name);
    toast(`Deleted ${f.name}`);
    showList();
    await refresh();
    host.changed();
  };

  // ---- events -------------------------------------------------------------------------------
  name.addEventListener("input", () => { followName(); changed("name"); });
  args.addEventListener("input", () => { followName(); changed("args"); });
  returns.addEventListener("change", () => changed("returns"));
  volatile.addEventListener("change", () => changed("returns"));
  documentation.addEventListener("input", () => changed(null));
  dependencies.addEventListener("input", () => changed(null));
  /** Python starts from its def line, which follows the name and arguments until the body is written. */
  const followName = () => {
    if (draft.kind === "python" && source.value === pythonStart(draft.name, draft.args)) editor.setValue(pythonStart(name.value.trim(), args.value));
  };
  kind.addEventListener("change", () => {
    const next = kind.value as FunctionKind;
    if (next === "python" && !source.value.trim()) editor.setValue(pythonStart(name.value.trim(), args.value));
    else if (draft.kind === "python" && source.value === pythonStart(draft.name, draft.args)) editor.setValue("");
    draft.kind = next;
    changed("kind");
    complain("source", "");
    if (next === "python") void askPython();
  });

  const maxWidth = () => Math.max(MIN_WIDTH, window.innerWidth - GRID_MIN);
  let width = Number(stored(WIDTH_KEY)) || DEFAULT_WIDTH;
  const applyWidth = () => {
    // The list needs less room than the code.
    const w = at === null && !expanded ? MIN_WIDTH : expanded ? maxWidth() : Math.min(maxWidth(), Math.max(MIN_WIDTH, width));
    panel.style.flexBasis = `${w}px`;
    divider.setAttribute("aria-valuenow", String(Math.round(w)));
    divider.setAttribute("aria-valuemin", String(MIN_WIDTH));
    divider.setAttribute("aria-valuemax", String(Math.round(maxWidth())));
    render();
  };
  const setWidth = (w: number) => {
    expanded = false; width = Math.min(maxWidth(), Math.max(MIN_WIDTH, w)); applyWidth();
    store(WIDTH_KEY, String(Math.round(width)));
  };
  divider.addEventListener("keydown", (e) => {
    const step = { ArrowLeft: width + 24, ArrowRight: width - 24, Home: MIN_WIDTH, End: maxWidth() }[e.key];
    if (step !== undefined) { e.preventDefault(); setWidth(step); }
  });
  divider.addEventListener("pointerdown", (e) => pointerDrag(divider, e, (m) => setWidth(panel.getBoundingClientRect().right - m.clientX)));
  panel.addEventListener("keydown", (e) => {
    const mod = (e.metaKey || e.ctrlKey) && !e.altKey;
    if (mod && e.key === "Enter" && at !== null) { e.preventDefault(); e.stopPropagation(); void (tab === 1 ? runTests() : runTry()); }
    else if (mod && e.key.toLowerCase() === "s" && at !== null) { e.preventDefault(); e.stopPropagation(); if (!saveBtn.disabled && !isBusy(saveBtn)) void save(); }
    else if (e.key === "Escape" && !e.defaultPrevented && !(e.target instanceof HTMLTextAreaElement)) { e.preventDefault(); controller.close(); }
  });

  let opener: HTMLElement | null = null;
  const controller: FunctionPanel = {
    get isOpen() { return isOpen; },
    open(target) {
      if (!isOpen) {
        opener = currentOpener();
        host.mount(panel); isOpen = true; editor.watch(true); applyWidth();
        window.addEventListener("resize", applyWidth);
      }
      if (target && target !== at) { at = null; }
      show(); redraw();
      title.focus();
      void refresh().then(() => { if (target && functions?.some((f) => f.name === target) && at !== target) edit(target); });
      void askPython();
    },
    setConnection(next) {
      if (next === connection) return;
      const again = next === "open";
      connection = next;
      if (again) { pythonAsked = false; offers = null; }
      render(); redraw();
      if (again && isOpen) { void refresh(); void askPython(); }
    },
    setViewOnly(next) {
      if (next === viewOnly) return;
      viewOnly = next;
      render(); redraw();
    },
    close() {
      if (!isOpen) return;
      const inside = panel.contains(document.activeElement);
      panel.remove(); isOpen = false; host.closed();
      window.removeEventListener("resize", applyWidth);
      editor.watch(false);
      if (inside && opener?.isConnected) opener.focus();
    },
  };
  showTab(0);
  show();
  render();
  return controller;
}
