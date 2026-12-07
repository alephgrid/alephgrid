// Evidence packs (docs/SECURITY.md, "Evidence packs"). Owners and auditors pick a period and
// download one zip archive: the receipts of the period with the keys to verify them, the
// changesets with their redlines, the decisions, the change history and, when the workbook
// keeps them, check results and lock proofs. Drawn as a document of record (Redline and Ledger).

import { downloadFile, seg } from "./api";
import { el, openModal, toast, toastError } from "./ui";

export type EvidenceScope = { kind: "workbook" | "space"; id: string; name: string };

const DAY = 86_400_000;

/** `YYYY-MM-DD` of a time, in the browser's zone. */
function isoDay(ms: number): string {
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** The start (or end) of a `YYYY-MM-DD` day in the browser's zone, in ms. */
function dayBound(day: string, end: boolean): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  if (!m) return null;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return end ? d.getTime() + DAY - 1 : d.getTime();
}

const CONTENTS: [string, string][] = [
  ["Receipts", "every receipt of the period, chained and signed, with the public keys"],
  ["Receipt log", "a signed, witnessed checkpoint the period's receipts rebuild, and public time stamps"],
  ["Changesets", "what agents proposed, the redline of each, and who decided"],
  ["Decisions", "approvals, rejections and reverts, from the audit log"],
  ["History", "every committed change, with who made it"],
  ["Checks and locks", "check results and lock proofs, when the workbook keeps them"],
  ["README", "how to verify it all, with or without Alephgrid"],
];

/** The evidence pack dialog for a workbook or a whole space. */
export function evidenceDialog(scope: EvidenceScope): void {
  const now = Date.now();
  const from = el("input", { type: "date", value: isoDay(now - 90 * DAY), "aria-label": "From" }) as HTMLInputElement;
  const to = el("input", { type: "date", value: isoDay(now), "aria-label": "To" }) as HTMLInputElement;
  const preset = (label: string, start: number, end = now) => el("button", { type: "button", class: "btn btn-small", onclick: () => { from.value = isoDay(start); to.value = isoDay(end); } }, label);
  const year = new Date(now).getFullYear();
  const quarterStart = new Date(year, Math.floor(new Date(now).getMonth() / 3) * 3, 1).getTime();
  const lastQuarterStart = new Date(new Date(quarterStart).getFullYear(), new Date(quarterStart).getMonth() - 3, 1).getTime();
  const error = el("div", { class: "dialog-error", role: "alert" });
  const result = el("div", { class: "evidence-result", hidden: true });
  const download = el("button", { type: "button", class: "btn btn-primary" }, "Download .zip");
  const close = el("button", { type: "button", class: "btn" }, "Close");
  const path = scope.kind === "workbook" ? `/api/workbooks/${seg(scope.id)}/evidence` : `/api/spaces/${seg(scope.id)}/evidence`;
  const dialog = el("div", { class: "dialog evidence-dialog", "data-errors": true },
    el("p", { class: "eyebrow" }, scope.kind === "workbook" ? "Workbook · evidence" : "Space · evidence"),
    el("h2", { class: "evidence-title" }, `Evidence pack for “${scope.name}”`),
    el("p", {}, "One archive an auditor can check without trusting this server: signed receipts, the changes behind them and the people who decided."),
    el("fieldset", { class: "evidence-period" },
      el("legend", {}, "Period"),
      el("div", { class: "evidence-dates" },
        el("label", { class: "field" }, el("span", {}, "From"), from),
        el("label", { class: "field" }, el("span", {}, "To"), to)),
      el("div", { class: "evidence-presets" },
        preset("Last 30 days", now - 30 * DAY), preset("This quarter", quarterStart), preset("Last quarter", lastQuarterStart, quarterStart - 1), preset("This year", new Date(year, 0, 1).getTime()))),
    el("dl", { class: "evidence-contents" }, ...CONTENTS.flatMap(([k, v]) => [el("dt", {}, k), el("dd", {}, v)])),
    error, result,
    el("div", { class: "dialog-actions" }, close, download));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  download.addEventListener("click", async () => {
    error.textContent = "";
    const start = dayBound(from.value, false), end = dayBound(to.value, true);
    if (start === null || end === null) { error.textContent = "Choose both days."; return; }
    if (start > end) { error.textContent = "The period starts after it ends."; return; }
    download.disabled = true;
    download.textContent = "Preparing…";
    try {
      const headers = await downloadFile(`${path}?from=${start}&to=${end}`, `alephgrid-evidence-${scope.id}.zip`);
      const receipt = headers.get("x-alephgrid-receipt");
      const contentId = headers.get("x-alephgrid-content-id");
      result.hidden = false;
      result.replaceChildren(el("div", { class: "receipt-stub", role: "status" },
        el("span", { class: "seal-mark", "aria-hidden": "true" }),
        el("span", {}, receipt ? `Exported and recorded as receipt #${receipt}.` : "Exported."),
        contentId ? el("span", { class: "mono", title: contentId }, ` Content id ${contentId.slice(0, 16)}…`) : null,
        el("span", { class: "muted" }, " Check it with alephgrid evidence verify, or verify_receipts.py inside.")));
      toast("Evidence pack downloaded", "success");
    } catch (e) {
      toastError(e, dialog);
    } finally {
      download.disabled = false;
      download.textContent = "Download .zip";
    }
  });
  download.focus();
}

/** The start of a `YYYY-MM-DD` day in UTC, in ms (assurance reports use UTC days). */
function utcDay(day: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  return m ? Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])) : null;
}

/** `YYYY-MM-DD` of a time in UTC. */
function utcIso(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

const REPORT_CONTENTS: [string, string][] = [
  ["Agent changes", "proposed, applied, rejected, reverted and auto-approved, with the trust bar"],
  ["Who could decide", "people per role, and whether separation of duties held"],
  ["Controls", "approval rules, checks, period locks, exposure budgets and sampled sign-off"],
  ["History integrity", "log checkpoints and their consistency proof, witnesses and public anchors"],
  ["Exceptions and links", "stale changes, unknown outcomes, drift, and receipts to verify"],
];

/**
 * The Agent Change Assurance Report dialog for a space (docs/SECURITY.md, "Assurance report"):
 * a period, by default the current quarter in UTC, and one signed HTML file to download.
 */
export function assuranceDialog(space: { id: string; name: string }): void {
  const now = new Date();
  const q = Math.floor(now.getUTCMonth() / 3) * 3;
  const quarterStart = Date.UTC(now.getUTCFullYear(), q, 1);
  const quarterEnd = Date.UTC(now.getUTCFullYear(), q + 3, 1) - DAY;
  const lastStart = Date.UTC(now.getUTCFullYear(), q - 3, 1);
  const from = el("input", { type: "date", value: utcIso(quarterStart), "aria-label": "From" }) as HTMLInputElement;
  const to = el("input", { type: "date", value: utcIso(quarterEnd), "aria-label": "To" }) as HTMLInputElement;
  const preset = (label: string, start: number, end: number) => el("button", { type: "button", class: "btn btn-small", onclick: () => { from.value = utcIso(start); to.value = utcIso(end); } }, label);
  const error = el("div", { class: "dialog-error", role: "alert" });
  const result = el("div", { class: "evidence-result", hidden: true });
  const download = el("button", { type: "button", class: "btn btn-primary" }, "Download report");
  const close = el("button", { type: "button", class: "btn" }, "Close");
  const dialog = el("div", { class: "dialog evidence-dialog", "data-errors": true },
    el("p", { class: "eyebrow" }, "Space · assurance"),
    el("h2", { class: "evidence-title" }, `Assurance report for “${space.name}”`),
    el("p", {}, "A signed document of record: what agents changed in the period and the controls around it. It holds counts and ids, not data."),
    el("fieldset", { class: "evidence-period" },
      el("legend", {}, "Period (UTC days)"),
      el("div", { class: "evidence-dates" },
        el("label", { class: "field" }, el("span", {}, "From"), from),
        el("label", { class: "field" }, el("span", {}, "To"), to)),
      el("div", { class: "evidence-presets" },
        preset("This quarter", quarterStart, quarterEnd), preset("Last quarter", lastStart, quarterStart - DAY),
        preset("This year", Date.UTC(now.getUTCFullYear(), 0, 1), Date.UTC(now.getUTCFullYear(), 11, 31)))),
    el("dl", { class: "evidence-contents" }, ...REPORT_CONTENTS.flatMap(([k, v]) => [el("dt", {}, k), el("dd", {}, v)])),
    error, result,
    el("div", { class: "dialog-actions" }, close, download));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  download.addEventListener("click", async () => {
    error.textContent = "";
    const start = utcDay(from.value), endDay = utcDay(to.value);
    if (start === null || endDay === null) { error.textContent = "Choose both days."; return; }
    const end = endDay + DAY - 1;
    if (start > end) { error.textContent = "The period starts after it ends."; return; }
    download.disabled = true;
    download.textContent = "Preparing…";
    try {
      const origin = encodeURIComponent(window.location.origin);
      const headers = await downloadFile(`/api/spaces/${seg(space.id)}/assurance?from=${start}&to=${end}&origin=${origin}`, `alephgrid-assurance-${space.id}.html`);
      const receipt = headers.get("x-alephgrid-receipt");
      const digest = headers.get("x-alephgrid-digest");
      result.hidden = false;
      result.replaceChildren(el("div", { class: "receipt-stub", role: "status" },
        el("span", { class: "seal-mark", "aria-hidden": "true" }),
        el("span", {}, receipt ? `Signed and recorded as receipt #${receipt}.` : "Signed."),
        digest ? el("span", { class: "mono", title: digest }, ` Digest ${digest.slice(0, 16)}…`) : null,
        el("span", { class: "muted" }, " Check it with alephgrid assurance verify.")));
      toast("Assurance report downloaded", "success");
    } catch (e) {
      toastError(e, dialog);
    } finally {
      download.disabled = false;
      download.textContent = "Download report";
    }
  });
  download.focus();
}
