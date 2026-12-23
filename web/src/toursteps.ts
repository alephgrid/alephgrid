// The guided tour's steps and words (docs/DESIGN.md, "Guided tour"; the engine is tour.ts).
// The story: bring in data, see a big table and query it, connect an agent, let the built-in
// Sample agent propose a change, read its redline in Review, sign it off, read the receipt,
// revert it. Each step finds its element on the real screen by what the screen already shows
// (classes, roles, `data-tour` marks on the hub), and is done when the screen shows the result.

import { appPath } from "./base";
import { api } from "./api";
import { features } from "./features";
import { SAMPLE_LABEL } from "./sample";
import { tour, type TourStep } from "./tour";

const $ = (selector: string) => document.querySelector<HTMLElement>(selector);
const withText = (selector: string, text: string) => [...document.querySelectorAll<HTMLElement>(selector)].find((e) => e.textContent?.trim() === text) ?? null;

const atHub = () => appPath() === "/";
// The hub is ready once its Get started panel has decided what to show (it asks the server).
const hubLoading = () => (atHub() && !$(".home-local") && !$(".home-layout:not(.home-loading) .home-start[data-ready]") ? "Loading your workbooks…" : null);
const atWorkbook = () => /^\/w\/[^/]+/.test(appPath());
const atInbox = () => appPath() === "/review";
/** The sample change's page once it exists, else any change's page. */
const atChange = () => {
  const p = tour.note("review");
  return p ? appPath() === p : /^\/review\/[^/]+\/[^/]+$/.test(appPath());
};
const shown = (e: HTMLElement | null) => !!e && !e.hidden && e.offsetParent !== null;

const tableOpen = () => !!$(".toolbar[data-table]");
/** The SQL tool stands in the panel under "More tools", which is closed until the person opens it. */
const sqlTool = () => $('.toolbar button[aria-label="SQL"], .tool-overflow button[aria-label="SQL"]');
const sqlOff = () => { const tool = sqlTool(); return !tool || tool.hidden; };
const sqlButton = () => (shown(sqlTool()) ? sqlTool() : $(".toolbar .tool-more"));
const openSql = () => (shown(sqlTool()) ? "Click SQL" : "Click More tools, then SQL");
const sqlPanel = () => $(".sql-workspace");
const sqlResult = () => $(".sql-results .result-table") ?? $(".sql-results .sql-error");
/** The owner's way to agent connections on the hub (Get started), shown while the tour runs. */
const agentsButton = () => $('[data-tour="agents"]');
const agentsDialog = () => $(".agents-dialog");
const signOff = () => $(".dialog.signoff");
/** A sampled check that still keeps Approve off (a space's rule asks for one, docs/GOVERNED_SCALE_PLAN.md G1). */
const sampling = () => !!$(".rv .sample") && !!$(".rv-bar-actions .btn-primary[disabled]");
/** The sign-off asks the approver to confirm they checked every row. */
const attest = () => $(".dialog.signoff input[type=checkbox]");
const state = (s: string) => !!$(`.rv-head .state-chip.state-${s}`);

const workbookLoading = () => {
  if (!atWorkbook()) return null;
  if (!$(".workbook") || $(".toolbar.toolbar-loading")) return "Opening the workbook…";
  // A sheet or the empty workbook card: anything else is still loading (sample data
  // takes a few seconds to generate).
  if (!$(".toolbar[data-open]") && !$(".grid-wrap .empty")) return "Opening the sheet…";
  return null;
};
const workbookPath = () => tour.note("workbook");

export const TOUR_STEPS: TourStep[] = [
  {
    id: "data",
    title: "Bring in data",
    place: "your workbooks",
    here: atHub,
    go: () => "/",
    waiting: hubLoading,
    target: () => $('[data-tour="sample-data"]') ?? $(".wb-row .wb-name"),
    text: () => $('[data-tour="sample-data"]')
      ? "Work starts with data: a CSV, Parquet, JSON or Excel file of any size, kept on this server. For this tour, use the sample: ten million US flights."
      : "Work starts with data. Open a workbook that has a table to go on.",
    ask: () => ($('[data-tour="sample-data"]') ? `Click “${SAMPLE_LABEL}”.` : "Click a workbook."),
    done: () => {
      if (!atWorkbook()) return false;
      tour.remember("workbook", appPath());
      return true;
    },
  },
  {
    id: "table",
    title: "A table of any size",
    place: "the workbook",
    here: atWorkbook,
    go: workbookPath,
    waiting: workbookLoading,
    target: () => (tableOpen() ? $(".grid-wrap") : $(".footer .tabs")),
    text: () => {
      if (!tableOpen()) return "The open sheet has no Table. Open one that has from the tabs below the grid, or go back to your workbooks and start with the sample.";
      const rows = $(".row-count .row-count-text")?.textContent?.trim();
      return `This table has ${rows || "many rows"}. The grid fetches only the rows on screen, so a table of any size opens at once, and sorting and filtering run on the server.`;
    },
    ask: () => (tableOpen() ? null : "Open a sheet with a Table."),
  },
  {
    id: "sql",
    title: "Query it",
    place: "the workbook",
    here: atWorkbook,
    go: workbookPath,
    waiting: workbookLoading,
    skip: sqlOff,
    target: sqlButton,
    text: () => "SQL is optional: everything in the grid works without it. A query reads the workbook's tables on the server and never changes them.",
    ask: () => `${openSql()}.`,
    done: () => atWorkbook() && !!sqlPanel(),
  },
  {
    id: "run",
    title: "Run the query",
    place: "the workbook",
    here: atWorkbook,
    go: workbookPath,
    waiting: workbookLoading,
    skip: sqlOff,
    target: () => (sqlPanel() ? $(".sql-workspace .sql-actions .btn-primary") : sqlButton()),
    also: () => [$(".sql-workspace .sql-editor")],
    text: () => (sqlPanel()
      ? "The editor starts with a first query: it groups the table by a text column and counts the rows. Run it as it is, or change it first."
      : "The SQL workspace is closed."),
    ask: () => (sqlPanel() ? "Click Run." : `${openSql()} to open it again.`),
    done: () => atWorkbook() && !!sqlResult(),
  },
  {
    id: "result",
    title: "Read the result",
    place: "the workbook",
    here: atWorkbook,
    go: workbookPath,
    target: () => $(".appbar .brand"),
    also: () => [$(".sql-workspace .sql-status")],
    text: () => {
      if ($(".sql-results .result-table")) return "The query ran on the server over every row, and only the result came to your browser. The line beside Run says how long it took and which revision of the data it read. Next, connect an agent.";
      if ($(".sql-results .sql-error")) return "The query stopped with the error shown; you can fix it later. Next, connect an agent.";
      return "Next, connect an agent.";
    },
    ask: () => "Click the mark at the top left to go back to your workbooks.",
    done: atHub,
  },
  {
    id: "agents",
    title: "Connect an agent",
    place: "your workbooks",
    here: atHub,
    go: () => "/",
    waiting: hubLoading,
    // Only a space's owner connects agents: without a space of their own, the sample shows it.
    skip: () => !agentsButton() && !agentsDialog(),
    target: agentsButton,
    text: () => "An agent is an MCP client, such as Claude, that reads your workbooks and changes them within limits. Unless a workbook is set otherwise, small changes apply at once and can be undone; deletions and large overwrites wait for a person to sign them off.",
    ask: () => "Click Agent connections.",
    done: () => !!agentsDialog(),
  },
  {
    id: "connect",
    title: "Make a connection",
    place: "your workbooks",
    here: () => !!agentsDialog() || atHub(),
    go: () => "/",
    waiting: () => (agentsDialog() ? null : hubLoading()),
    skip: () => !agentsButton() && !agentsDialog(),
    target: () => $(".agents-dialog .agents-new") ?? agentsButton(),
    text: () => (agentsDialog()
      ? "A connection lets one agent read this space for a number of days, within a daily read budget. Its token is shown once, and you can revoke it here at any time."
      : "The Agent connections dialog is closed."),
    ask: () => (agentsDialog() ? "Type a name, such as Claude on my laptop, then click Create connection." : "Click Agent connections to open it again."),
    done: () => !!$(".agents-dialog .agent-setup"),
  },
  {
    id: "sample",
    title: "See a proposal",
    place: "your workbooks",
    here: () => !!agentsDialog() || atHub(),
    go: () => "/",
    waiting: () => (agentsDialog() ? null : hubLoading()),
    target: () => $(".agents-dialog .agent-setup"),
    text: () => ($(".agents-dialog .agent-setup")
      ? "These lines connect your agent: run the Claude Code line in a terminal, or add the config to Claude Desktop. To see a change now, let the built-in Sample agent propose one to a small invoices workbook."
      : "To see what an agent's change looks like, let the built-in Sample agent propose one to a small invoices workbook. Nothing is applied until you sign it off."),
    action: {
      label: "Propose a sample change",
      run: async () => {
        const s = await api.tourSample();
        tour.remember("changeset", s.changeset);
        tour.remember("review", `/review/${encodeURIComponent(s.workbook)}/${encodeURIComponent(s.changeset)}`);
        tour.remember("space", s.space_name);
        tour.remember("self", s.self_approval ? "1" : "");
        // Close the dialog and show the workbooks again: Review now counts the change.
        const dialog = agentsDialog();
        if (dialog) withText(".agents-dialog .dialog-actions button", "Close")?.click();
        tour.navigate("/");
      },
    },
    done: () => !!tour.note("changeset") && !agentsDialog(),
  },
  {
    id: "review",
    title: "Open Review",
    place: "your workbooks",
    here: atHub,
    go: () => "/",
    waiting: hubLoading,
    target: () => $('[data-tour="review"]'),
    text: () => (tour.note("self")
      ? `The Sample agent proposed a change to “Sample: invoices”. It acts for you, so the sample is in “${tour.note("space")}”, a space of your own that lets you approve it. In other spaces another person approves such changes, unless an owner allows self-approval.`
      : "The Sample agent proposed a change to the workbook “Sample: invoices”. Every change that waits for you is listed in Review."),
    ask: () => "Click Review.",
    done: () => appPath().startsWith("/review"),
  },
  {
    id: "inbox",
    title: "Pick the change",
    place: "Review",
    here: atInbox,
    go: () => "/review",
    waiting: () => (atInbox() && !$(".inbox") ? "Loading Review…" : null),
    target: () => {
      const cs = tour.note("changeset");
      const rows = [...document.querySelectorAll<HTMLElement>(".inbox-row")];
      return rows.find((r) => cs && r.getAttribute("href")?.endsWith(`/${encodeURIComponent(cs)}`)) ?? rows[0] ?? null;
    },
    text: () => "Each change an agent proposed waits here, with the tables it touches and how many rows it adds, changes and deletes.",
    ask: () => {
      const cs = tour.note("changeset");
      const row = [...document.querySelectorAll<HTMLElement>(".inbox-row")].find((r) => cs && r.getAttribute("href")?.endsWith(`/${encodeURIComponent(cs)}`));
      const title = row?.querySelector(".inbox-title strong")?.textContent?.trim();
      return title ? `Click “${title}”.` : "Click the change.";
    },
    done: atChange,
  },
  {
    id: "redline",
    title: "Read the redline",
    place: "the change's page",
    here: atChange,
    go: () => tour.note("review"),
    waiting: () => (atChange() && !$(".rv .rv-bar") ? "Loading the change…" : null),
    target: () => $(".rv-bar-actions .btn-primary"),
    also: () => [$(".rv-diff"), $(".rv-rationale")],
    text: () => `This is the redline: each changed cell shows the new value, with the old one struck through above it. The agent's reason is beside it, and nothing has been written yet.${sampling() ? " A rule of this space asks for a sampled check first: below the redline, mark each sampled row correct or wrong." : ""}`,
    ask: () => (sampling() ? "Mark each sampled row, then click Approve." : "When you have read it, click Approve."),
    done: () => atChange() && (!!signOff() || state("applied") || state("reverted")),
  },
  {
    id: "sign",
    title: "Sign it off",
    place: "the change's page",
    here: atChange,
    go: () => tour.note("review"),
    waiting: () => (atChange() && !$(".rv .rv-bar") ? "Loading the change…" : null),
    target: () => $(".dialog.signoff .btn-primary") ?? $(".rv-bar-actions .btn-primary"),
    also: () => [signOff()],
    text: () => (signOff()
      ? `The sign-off says in one sentence what will be applied. Your decision goes into the receipt ledger with your name.${tour.note("self") ? " You may approve it because the sample is in a space of your own." : ""}`
      : "The sign-off is closed."),
    ask: () => (signOff() ? `${attest() ? "Confirm that you checked every row, then click" : "Click"} Sign and apply.${tour.note("self") ? " If you are asked to confirm it is you, do so." : ""}` : "Click Approve to open it again."),
    done: () => atChange() && (state("applied") || state("reverted")),
  },
  {
    id: "receipt",
    title: "The receipt",
    place: "the change's page",
    here: atChange,
    go: () => tour.note("review"),
    waiting: () => (atChange() && !$(".rv .rv-bar") ? "Loading the change…" : null),
    target: () => withText(".rv-bar-actions button", "Revert"),
    also: () => [$(".rv .receipt")],
    text: () => "The change was applied in a new revision. The receipt says who signed it and when; the ledger keeps it, and evidence packs include it.",
    ask: () => "To take the change back, click Revert.",
    done: () => atChange() && state("reverted"),
  },
  {
    id: "end",
    title: "That is the loop",
    place: "the change's page",
    here: () => true,
    target: () => (atChange() ? $(".rv .receipt") : null),
    text: () => "Reverting applied a new change; the first one and its receipt stay on record. Agents propose, you read the redline and sign off, and each decision leaves a receipt. Help, Take the tour shows this again.",
    finish: true,
  },
];

/** Without Review the story ends with the result of the query. */
export function defineTour(): void {
  const end = TOUR_STEPS.findIndex((s) => s.id === "agents");
  tour.define(features().review ? TOUR_STEPS : [
    ...TOUR_STEPS.slice(0, end - 1),
    { id: "result", title: "Read the result", place: "the workbook", here: () => true, target: () => $(".sql-workspace .sql-status"), finish: true,
      text: () => "The query ran over every row on the server, and only the result came to your browser. Help, Take the tour shows this again." },
  ]);
}
