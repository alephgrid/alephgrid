// Approval rules of a space (docs/GOVERNED_SCALE_PLAN.md B3). An ordered list: the first rule
// that matches a changeset decides how it is approved (automatically within bounds, by N
// people, or not at all). No rule: one person decides. Owners edit the list after a recent
// sign-in; every save leaves a receipt with the digest of each rule.

import { http, seg, type SpaceListing } from "./api";
import { withStepUp } from "./agents";
import type { PolicyRule, SpacePolicy } from "./protocol";
import { icon } from "./icons";
import { el, formDialog, panelDialog, refusal, toast, toastError } from "./ui";

export const policyApi = {
  get: (space: string) => http<SpacePolicy>("GET", `/api/spaces/${seg(space)}/policy`),
  put: (space: string, rules: PolicyRule[]) =>
    http<SpacePolicy & { receipt?: { seq: number; hash: string; kid: string } }>("PUT", `/api/spaces/${seg(space)}/policy`, { rules }),
};

const list = (xs: string[]) => xs.join(", ");
const split = (s: string) => s.split(",").map((x) => x.trim()).filter(Boolean);
const num = (s: string) => (s.trim() === "" ? undefined : Math.max(0, Math.floor(Number(s))));

/** A rule in one plain sentence: when it applies, then what happens. */
export function describeRule(r: PolicyRule): string {
  const m = r.match;
  const when: string[] = [];
  if (m.tables.length) when.push(`touches ${list(m.tables)}`);
  if (m.kinds.length) when.push(`${list(m.kinds)}`);
  if (m.columns.length) when.push(`changes ${list(m.columns)}`);
  if (m.min_rows !== undefined) when.push(`at least ${m.min_rows.toLocaleString()} rows`);
  if (m.max_rows !== undefined) when.push(`at most ${m.max_rows.toLocaleString()} rows`);
  if (m.tainted !== undefined) when.push(m.tainted ? "from a tainted run" : "from an untainted run");
  if (m.agents.length) when.push(`from ${list(m.agents)}`);
  const cond = when.length ? `When a change ${when.join(", ")}` : "Any change";
  switch (r.action) {
    case "auto_approve": return `${cond}: applies at once, decided by this rule (up to ${(r.max_rows ?? 1000).toLocaleString()} rows; never deletes, tainted runs or failing checks).`;
    case "require": return `${cond}: needs ${r.approvals ?? 1} approval${(r.approvals ?? 1) === 1 ? "" : "s"} from different ${r.role ? `${r.role}s` : "people who decide"}, never the person the agent acts for.${sampleWords(r)}`;
    default: return `${cond}: refused.`;
  }
}

/** A sampled check in words (docs/GOVERNED_SCALE_PLAN.md G1). */
function sampleWords(r: PolicyRule): string {
  const sm = r.sample;
  if (!sm) return "";
  const pct = (x: number) => `${Math.round(x * 1000) / 10}%`;
  return ` From ${(sm.min_rows ?? 1000).toLocaleString()} rows, approval follows a check of a random sample: at most ${pct(sm.tolerable_rate)} wrong, at ${pct(sm.confidence)} confidence${sm.strata_column ? `, stratified by ${sm.strata_column}` : ""}.`;
}

/** A percentage typed by a person, as a fraction (blank: undefined). */
const fraction = (s: string) => (s.trim() === "" ? undefined : Number(s) / 100);

async function editRule(existing: PolicyRule | null): Promise<PolicyRule | null> {
  const r = existing;
  let out: PolicyRule | null = null;
  const v = await formDialog(r ? `Change rule “${r.name}”` : "Add a rule", [
    { name: "name", label: "Name", value: r?.name ?? "", placeholder: "e.g. Two people for the ledger" },
    { name: "action", label: "Then", type: "select", value: r?.action ?? "require", options: [
      { value: "require", label: "Require approvals" }, { value: "auto_approve", label: "Approve automatically (bounded)" }, { value: "block", label: "Refuse the change" }] },
    { name: "approvals", label: "Approvals needed (require)", type: "number", value: String(r?.approvals ?? 2) },
    { name: "role", label: "Approvers are at least (require)", type: "select", value: r?.role ?? "", options: [
      { value: "", label: "the space's deciding role" }, { value: "editor", label: "editor" }, { value: "owner", label: "owner" }] },
    { name: "auto_rows", label: "Most rows (approve automatically)", type: "number", value: r?.max_rows !== undefined ? String(r.max_rows) : "", placeholder: "1000" },
    { name: "sample_rows", label: "Check a random sample from rows (require)", type: "number", value: r?.sample ? String(r.sample.min_rows ?? 1000) : "", placeholder: "blank: no sample" },
    { name: "sample_rate", label: "Tolerable wrong rows, % (sample)", type: "number", value: r?.sample ? String(Math.round(r.sample.tolerable_rate * 1000) / 10) : "2" },
    { name: "sample_confidence", label: "Confidence, % (sample)", type: "number", value: r?.sample ? String(Math.round(r.sample.confidence * 1000) / 10) : "95" },
    { name: "sample_column", label: "Stratify the sample by column", value: r?.sample?.strata_column ?? "", placeholder: "e.g. amount; blank: none" },
    { name: "sample_bands", label: "Bands of a numeric column (sample)", type: "number", value: r?.sample?.bands !== undefined ? String(r.sample.bands) : "", placeholder: "4" },
    { name: "tables", label: "When it touches tables", value: list(r?.match.tables ?? []), placeholder: "comma-separated; empty: any" },
    { name: "kinds", label: "When it does", value: list(r?.match.kinds ?? []), placeholder: "insert, update, delete, create, descriptions" },
    { name: "columns", label: "When it changes columns", value: list(r?.match.columns ?? []), placeholder: "comma-separated" },
    { name: "min_rows", label: "At least rows", type: "number", value: r?.match.min_rows !== undefined ? String(r.match.min_rows) : "" },
    { name: "max_rows", label: "At most rows", type: "number", value: r?.match.max_rows !== undefined ? String(r.match.max_rows) : "" },
    { name: "tainted", label: "Tainted runs", type: "select", value: r?.match.tainted === undefined ? "" : String(r.match.tainted), options: [
      { value: "", label: "any" }, { value: "true", label: "only tainted" }, { value: "false", label: "only untainted" }] },
    { name: "agents", label: "From agent connections", value: list(r?.match.agents ?? []), placeholder: "connection ids, comma-separated" },
  ], r ? "Keep" : "Add", (vals) => {
    if (!vals.name.trim()) return "Give the rule a name";
    const action = vals.action as PolicyRule["action"];
    const sampled = action === "require" && vals.sample_rows.trim() !== "";
    const rate = fraction(vals.sample_rate), confidence = fraction(vals.sample_confidence);
    if (sampled && (rate === undefined || !(rate >= 0.001 && rate <= 0.2))) return "A tolerable share of wrong rows is between 0.1% and 20%";
    if (sampled && (confidence === undefined || !(confidence >= 0.8 && confidence <= 0.999))) return "A confidence is between 80% and 99.9%";
    out = {
      id: r?.id ?? "", name: vals.name.trim(), action,
      match: { tables: split(vals.tables), kinds: split(vals.kinds), columns: split(vals.columns), agents: split(vals.agents),
        min_rows: num(vals.min_rows), max_rows: num(vals.max_rows), tainted: vals.tainted === "" ? undefined : vals.tainted === "true" },
      approvals: action === "require" ? num(vals.approvals) ?? 1 : undefined,
      role: action === "require" && vals.role ? (vals.role as PolicyRule["role"]) : undefined,
      max_rows: action === "auto_approve" ? num(vals.auto_rows) : undefined,
      sample: sampled ? { tolerable_rate: rate as number, confidence: confidence as number, min_rows: num(vals.sample_rows),
        strata_column: vals.sample_column.trim() || undefined, bands: num(vals.sample_bands) } : undefined,
    };
    return null;
  });
  return v ? out : null;
}

/** "Approval rules…" in a space's settings. Owners edit; everyone with a role reads. */
export function rulesDialog(space: SpaceListing): void {
  const owner = space.role === "owner";
  panelDialog("Approval rules", async (body) => {
    const saved = await policyApi.get(space.id);
    let rules: PolicyRule[] = saved.rules.map((r) => ({ ...r }));
    let dirty = false;
    const draw = () => {
      const move = (i: number, d: number) => { const j = i + d; if (j < 0 || j >= rules.length) return; [rules[i], rules[j]] = [rules[j], rules[i]]; dirty = true; draw(); };
      const rows = rules.map((r, i) => el("li", { class: "control-row" },
        el("div", { class: "control-main" },
          el("span", { class: "mono muted" }, `${i + 1}.`),
          el("strong", {}, r.name),
          el("span", { class: `state-chip rule-${r.action}` }, r.action.replace("_", " ")),
          el("p", { class: "check-detail" }, describeRule(r))),
        owner ? el("div", { class: "control-actions" },
          el("button", { class: "btn btn-small", type: "button", "aria-label": `Move ${r.name} up`, disabled: i === 0, onclick: () => move(i, -1) }, icon("arrowUp", 14)),
          el("button", { class: "btn btn-small", type: "button", "aria-label": `Move ${r.name} down`, disabled: i === rules.length - 1, onclick: () => move(i, 1) }, icon("arrowDown", 14)),
          el("button", { class: "btn btn-small", type: "button", onclick: async () => { const n = await editRule(r); if (n) { rules[i] = n; dirty = true; draw(); } } }, "Change…"),
          el("button", { class: "btn btn-small", type: "button", onclick: () => { rules.splice(i, 1); dirty = true; draw(); } }, "Remove")) : null));
      const save = el("button", { class: "btn btn-primary", type: "button", disabled: !dirty }, "Save rules");
      save.addEventListener("click", async () => {
        const msg = await refusal(async () => {
          const res = await withStepUp(() => policyApi.put(space.id, rules));
          rules = res.rules.map((r) => ({ ...r }));
          dirty = false;
          toast(`Rules saved${res.receipt ? `; receipt #${res.receipt.seq}` : ""}`, "success");
        });
        if (msg) toastError(new Error(msg), body);
        draw();
      });
      body.replaceChildren(
        el("p", { class: "dialog-lede" }, "The first rule that matches a change an agent proposes decides how it is approved. With no match, one person who decides approves it, and never the person the agent acts for unless the space allows it."),
        rows.length ? el("ol", { class: "control-list" }, ...rows) : el("p", { class: "muted" }, owner ? "No rules yet, so one person decides every change. Add a rule to ask for two people, approve small changes automatically, or refuse some." : "No rules: one person decides every change."),
        el("p", { class: "muted mono check-detail" }, `policy ${saved.digest.slice(0, 12)}…`),
        ...(owner ? [el("div", { class: "dialog-actions share-actions" },
          el("button", { class: "btn", type: "button", onclick: async () => { const n = await editRule(null); if (n) { rules.push(n); dirty = true; draw(); } } }, "Add a rule…"),
          save)] : []));
    };
    draw();
  }, { lede: `How changes proposed by agents in “${space.name}” are approved.` });
}
