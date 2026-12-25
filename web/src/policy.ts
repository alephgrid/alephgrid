// Approval rules of a space (docs/TEAMS.md). An ordered list: the first rule
// that matches a changeset decides how it is approved (automatically within bounds, by N
// people, or not at all). No rule: one person decides. Owners edit the list after a recent
// sign-in; every save leaves a receipt with the digest of each rule.

import { http, seg, type SpaceListing } from "./api";
import { withStepUp } from "./agents";
import type { PolicyRule, SpacePolicy } from "./protocol";
import { icon } from "./icons";
import { el, formDialog, panelDialog, refusal, toast, toastError, wrong } from "./ui";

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
  if (m.amount) when.push(amountWords(m.amount));
  if (m.tainted !== undefined) when.push(m.tainted ? "from a tainted run" : "from an untainted run");
  if (m.agents.length) when.push(`from ${list(m.agents)}`);
  if (m.premise_moved !== undefined) when.push(m.premise_moved ? "whose evidence moved since it was read" : "whose evidence did not move");
  if (m.unread_rows !== undefined) when.push(m.unread_rows ? "that changes rows its agent never read" : "that changes only rows its agent read");
  const cond = when.length ? `When a change ${when.join(", ")}` : "Any change";
  switch (r.action) {
    case "auto_approve": return r.trust
      ? `${cond}: applies at once for an agent whose changes to every column it touches were kept at least ${pctText(r.trust.min_rate)} of the time over at least ${r.trust.min_outcomes} decided changes (up to ${(r.max_rows ?? 1000).toLocaleString()} rows; never deletes, tainted runs or failing checks). Other agents go to the next rule.`
      : `${cond}: approves nothing until it names the track record an agent must have earned.`;
    case "require": return `${cond}: needs ${r.approvals ?? 1} approval${(r.approvals ?? 1) === 1 ? "" : "s"} from different ${r.role ? `${r.role}s` : "people who decide"}, never the person the agent acts for.${r.require_read ? " Refused when it changes rows its agent never read." : ""}${sampleWords(r)}`;
    default: return `${cond}: refused.`;
  }
}

const pctText = (x: number) => `${Math.round(x * 1000) / 10}%`;

type AmountMatch = NonNullable<PolicyRule["match"]["amount"]>;

/** An amount condition in words: "with amount in payments of at least 10,000 on any row it touches". */
function amountWords(a: AmountMatch): string {
  const n = (x: number) => x.toLocaleString();
  const size = a.at_least !== undefined && a.at_most !== undefined ? `between ${n(a.at_least)} and ${n(a.at_most)}`
    : a.at_least !== undefined ? `of at least ${n(a.at_least)}` : `of at most ${n(a.at_most ?? 0)}`;
  return `with ${a.column} in ${a.table} ${size} on any row it touches`;
}

/** A typed amount (blank: undefined; commas allowed). */
const amount = (s: string) => (s.trim() === "" ? undefined : Number(s.replace(/[,\s_]/g, "")));

/** A sampled check in words (docs/TEAMS.md). */
function sampleWords(r: PolicyRule): string {
  const sm = r.sample;
  if (!sm) return "";
  const pct = (x: number) => `${Math.round(x * 1000) / 10}%`;
  const how = sm.method === "amount"
    ? `rows drawn in proportion to ${sm.amount_column ?? "their amount"}, at most ${pct(sm.tolerable_rate)} of the amount misstated`
    : `at most ${pct(sm.tolerable_rate)} wrong${sm.strata_column ? `, stratified by ${sm.strata_column}` : ""}`;
  const stages = (sm.stages ?? 1) > 1 ? `; more rows may be drawn in up to ${sm.stages} stages` : "";
  return ` From ${(sm.min_rows ?? 1000).toLocaleString()} rows, approval follows a check of a random sample: ${how}, at ${pct(sm.confidence)} confidence${stages}.`;
}

/** A percentage typed by a person, as a fraction (blank: undefined). */
const fraction = (s: string) => (s.trim() === "" ? undefined : Number(s) / 100);

async function editRule(existing: PolicyRule | null): Promise<PolicyRule | null> {
  const r = existing;
  let out: PolicyRule | null = null;
  const WHEN = "When a change", THEN = "Then", SAMPLE = "Sampled check", MORE = "More conditions";
  const require = (v: Record<string, string>) => v.action === "require";
  const auto = (v: Record<string, string>) => v.action === "auto_approve";
  const sampling = (v: Record<string, string>) => require(v) && v.sample_rows.trim() !== "";
  const v = await formDialog(r ? `Change rule “${r.name}”` : "Add a rule", [
    { name: "name", label: "Name", value: r?.name ?? "", placeholder: "e.g. Two people for large payments" },
    { name: "tables", label: "Touches tables", group: WHEN, value: list(r?.match.tables ?? []), placeholder: "comma-separated; blank: any table" },
    { name: "kinds", label: "Does", group: WHEN, value: list(r?.match.kinds ?? []), placeholder: "insert, update, delete, create, descriptions; blank: anything" },
    { name: "columns", label: "Changes columns", group: WHEN, value: list(r?.match.columns ?? []), placeholder: "comma-separated; blank: any column" },
    { name: "amount_column", label: "Touches an amount (table.column)", group: WHEN, value: r?.match.amount ? `${r.match.amount.table}.${r.match.amount.column}` : "", placeholder: "e.g. payments.amount; blank: any",
      hint: "The largest value of the column, ignoring sign, among the rows the change adds, changes or deletes." },
    { name: "amount_least", label: "Amount at least", group: WHEN, when: (x) => x.amount_column.trim() !== "", value: r?.match.amount?.at_least !== undefined ? String(r.match.amount.at_least) : "", placeholder: "e.g. 10000" },
    { name: "amount_most", label: "Amount at most", group: WHEN, when: (x) => x.amount_column.trim() !== "", value: r?.match.amount?.at_most !== undefined ? String(r.match.amount.at_most) : "", placeholder: "blank: no limit" },
    { name: "action", label: "What happens", group: THEN, type: "select", value: r?.action ?? "require", options: [
      { value: "require", label: "People approve it" }, { value: "auto_approve", label: "It applies by itself, for agents that earned it" }, { value: "block", label: "It is refused" }] },
    { name: "approvals", label: "Approvals needed", group: THEN, when: require, type: "number", value: String(r?.approvals ?? 2) },
    { name: "role", label: "Approvers are at least", group: THEN, when: require, type: "select", value: r?.role ?? "", options: [
      { value: "", label: "the space's deciding role" }, { value: "editor", label: "editor" }, { value: "owner", label: "owner" }] },
    { name: "require_read", label: "Changes to rows the agent never read", group: THEN, when: require, type: "select", value: r?.require_read ? "refuse" : "", options: [
      { value: "", label: "may be approved" }, { value: "refuse", label: "are refused (read proof)" }] },
    { name: "sample_rows", label: "Check a random sample from this many rows", group: THEN, when: require, type: "number", value: r?.sample ? String(r.sample.min_rows ?? 1000) : "", placeholder: "blank: no sample" },
    { name: "auto_rows", label: "Most rows", group: THEN, when: auto, type: "number", value: r?.max_rows !== undefined ? String(r.max_rows) : "", placeholder: "1000" },
    { name: "trust_rate", label: "Agent's changes kept at least, %", group: THEN, when: auto, type: "number", value: r?.trust ? String(Math.round(r.trust.min_rate * 1000) / 10) : "98",
      hint: "Per column the change touches, from the agent's earned record. Below it, the next rule decides." },
    { name: "trust_outcomes", label: "Over at least this many decided changes", group: THEN, when: auto, type: "number", value: r?.trust ? String(r.trust.min_outcomes) : "50" },
    { name: "sample_rate", label: "Tolerable wrong rows, %", group: SAMPLE, when: sampling, type: "number", value: r?.sample ? String(Math.round(r.sample.tolerable_rate * 1000) / 10) : "2" },
    { name: "sample_confidence", label: "Confidence, %", group: SAMPLE, when: sampling, type: "number", value: r?.sample ? String(Math.round(r.sample.confidence * 1000) / 10) : "95" },
    { name: "sample_column", label: "Stratify by column", group: SAMPLE, when: sampling, value: r?.sample?.strata_column ?? "", placeholder: "e.g. amount; blank: none" },
    { name: "sample_bands", label: "Bands of a numeric column", group: SAMPLE, when: sampling, type: "number", value: r?.sample?.bands !== undefined ? String(r.sample.bands) : "", placeholder: "4" },
    { name: "sample_amount", label: "Draw by amount: the amount column", group: SAMPLE, when: sampling, value: r?.sample?.method === "amount" ? r.sample.amount_column ?? "" : "", placeholder: "blank: every row as likely" },
    { name: "sample_stages", label: "Stages a sample may grow in", group: SAMPLE, when: sampling, type: "number", value: r?.sample?.stages !== undefined ? String(r.sample.stages) : "1", hint: "Above 1: when the marks leave the result open, a reviewer can draw more rows." },
    { name: "min_rows", label: "At least rows", group: MORE, type: "number", value: r?.match.min_rows !== undefined ? String(r.match.min_rows) : "" },
    { name: "max_rows", label: "At most rows", group: MORE, type: "number", value: r?.match.max_rows !== undefined ? String(r.match.max_rows) : "" },
    { name: "agents", label: "From agent connections", group: MORE, value: list(r?.match.agents ?? []), placeholder: "connection ids, comma-separated; blank: any agent" },
    { name: "tainted", label: "Runs that read free text", group: MORE, type: "select", value: r?.match.tainted === undefined ? "" : String(r.match.tainted), options: [
      { value: "", label: "any" }, { value: "true", label: "only those" }, { value: "false", label: "only the others" }] },
    { name: "premise_moved", label: "Evidence the agent read", group: MORE, type: "select", value: r?.match.premise_moved === undefined ? "" : String(r.match.premise_moved), options: [
      { value: "", label: "any" }, { value: "true", label: "only when it moved since the read" }, { value: "false", label: "only when it did not move" }] },
    { name: "unread_rows", label: "Rows the agent read", group: MORE, type: "select", value: r?.match.unread_rows === undefined ? "" : String(r.match.unread_rows), options: [
      { value: "", label: "any" }, { value: "true", label: "only changes to rows it never read" }, { value: "false", label: "only changes to rows it read" }] },
  ], r ? "Keep" : "Add", (vals) => {
    if (!vals.name.trim()) return wrong("name", "Give the rule a name");
    const action = vals.action as PolicyRule["action"];
    const sampled = action === "require" && vals.sample_rows.trim() !== "";
    const rate = fraction(vals.sample_rate), confidence = fraction(vals.sample_confidence);
    if (sampled && (rate === undefined || !(rate >= 0.001 && rate <= 0.2))) return wrong("sample_rate", "A tolerable share of wrong rows is between 0.1% and 20%");
    if (sampled && (confidence === undefined || !(confidence >= 0.8 && confidence <= 0.999))) return wrong("sample_confidence", "A confidence is between 80% and 99.9%");
    const minRate = fraction(vals.trust_rate), minOutcomes = num(vals.trust_outcomes);
    if (action === "auto_approve" && (minRate === undefined || !(minRate >= 0.5 && minRate <= 1))) return wrong("trust_rate", "An automatic approval names a kept rate between 50% and 100%");
    if (action === "auto_approve" && (minOutcomes === undefined || minOutcomes < 1 || minOutcomes > 1000)) return wrong("trust_outcomes", "An automatic approval names 1 to 1,000 decided changes");
    const stages = num(vals.sample_stages);
    if (sampled && stages !== undefined && (stages < 1 || stages > 4)) return wrong("sample_stages", "A sample grows in 1 to 4 stages");
    const tri = (v: string) => (v === "" ? undefined : v === "true");
    let amountMatch: AmountMatch | undefined;
    const col = vals.amount_column.trim();
    const least = amount(vals.amount_least), most = amount(vals.amount_most);
    if (col || least !== undefined || most !== undefined) {
      const dot = col.lastIndexOf(".");
      if (dot <= 0 || dot === col.length - 1) return wrong("amount_column", "Name the amount as table.column, e.g. payments.amount");
      if (least === undefined && most === undefined) return wrong("amount_least", "Give a least or a most amount");
      if ([least, most].some((x) => x !== undefined && !(Number.isFinite(x) && x >= 0))) return wrong("amount_least", "Amounts are sizes: zero or more");
      if (least !== undefined && most !== undefined && least > most) return wrong("amount_most", "The least amount is more than the most");
      amountMatch = { table: col.slice(0, dot).trim(), column: col.slice(dot + 1).trim(), at_least: least, at_most: most };
    }
    out = {
      id: r?.id ?? "", name: vals.name.trim(), action,
      match: { tables: split(vals.tables), kinds: split(vals.kinds), columns: split(vals.columns), agents: split(vals.agents),
        min_rows: num(vals.min_rows), max_rows: num(vals.max_rows), tainted: tri(vals.tainted), premise_moved: tri(vals.premise_moved), unread_rows: tri(vals.unread_rows),
        amount: amountMatch },
      approvals: action === "require" ? num(vals.approvals) ?? 1 : undefined,
      role: action === "require" && vals.role ? (vals.role as PolicyRule["role"]) : undefined,
      max_rows: action === "auto_approve" ? num(vals.auto_rows) : undefined,
      trust: action === "auto_approve" ? { min_rate: minRate as number, min_outcomes: minOutcomes as number } : undefined,
      require_read: action === "require" && vals.require_read === "refuse" ? true : undefined,
      sample: sampled ? { tolerable_rate: rate as number, confidence: confidence as number, min_rows: num(vals.sample_rows),
        strata_column: vals.sample_column.trim() || undefined, bands: num(vals.sample_bands),
        method: vals.sample_amount.trim() ? "amount" : undefined, amount_column: vals.sample_amount.trim() || undefined, stages } : undefined,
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
        el("p", { class: "dialog-lede" }, "The first rule that matches a change an agent proposes decides how it is approved. With no match, one person who decides approves it, and never the person the agent acts for unless the space allows it. An automatic approval is an approval in advance, within limits, for agents that earned it: it names the track record an agent must have on every column it changes."),
        rows.length ? el("ol", { class: "control-list" }, ...rows) : el("p", { class: "muted" }, owner ? "No rules yet, so one person decides every change. Add a rule to ask for two people, approve small changes automatically, or refuse some." : "No rules: one person decides every change."),
        el("p", { class: "muted mono check-detail" }, `policy ${saved.digest.slice(0, 12)}…`),
        ...(owner ? [el("div", { class: "dialog-actions share-actions" },
          el("button", { class: "btn", type: "button", onclick: async () => { const n = await editRule(null); if (n) { rules.push(n); dirty = true; draw(); } } }, "Add a rule…"),
          save)] : []));
    };
    draw();
  }, { lede: `How changes proposed by agents in “${space.name}” are approved.` });
}
