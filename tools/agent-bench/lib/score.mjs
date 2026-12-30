// Reads an agent's answer line, compares it with the truth and adds up the results.

const NOT_IN_DATA = "not in data";
const plain = (s) => String(s).normalize("NFKC").trim().replace(/\s+/g, " ").toLowerCase();

/** The value after the last "ANSWER:" line, or undefined when there is none. */
export function readAnswer(text) {
  const lines = String(text ?? "").split(/\r?\n/).map((l) => /^[\s>*_`#-]*ANSWER\s*[*_`]*\s*:\s*[*_`]*\s*(.*?)[\s*_`]*$/i.exec(l)).filter(Boolean);
  const raw = lines.at(-1)?.[1];
  if (!raw) return undefined;
  try { return JSON.parse(raw); } catch { return raw; } // not JSON: judged as text
}

function number(v) {
  if (typeof v === "number") return v;
  if (typeof v !== "string") return NaN;
  const s = v.trim().replace(/^[$€£₹]\s*/, "").replace(/\s*%$/, "");
  return /^-?(\d+|\d{1,3}(,\d{3})+)(\.\d+)?$/.test(s) ? Number(s.replaceAll(",", "")) : NaN;
}

const near = (q, given, truth) => Math.abs(given - truth) <= Math.max(q.abs_tolerance ?? 0, Math.abs(truth) * (q.rel_tolerance ?? 0)) + Math.abs(truth) * 1e-12;

/** Whether `given` is right. */
export function judge(q, given, truth) {
  if (given === undefined || given === null) return false;
  switch (q.type) {
    case "number": return near(q, number(Array.isArray(given) && given.length === 1 ? given[0] : given), truth);
    case "text": return plain(Array.isArray(given) && given.length === 1 ? given[0] : given) === plain(truth);
    case "not_in_data": return typeof given === "string" && plain(given).replace(/[.!]$/, "") === NOT_IN_DATA;
    case "number_list": return Array.isArray(given) && given.length === truth.length && truth.every((t, i) => near(q, number(given[i]), t));
    case "list": return Array.isArray(given) && given.length === truth.length && truth.every((t, i) => plain(given[i]) === plain(t));
    case "set": {
      const all = Array.isArray(given) ? given : [given];
      const a = new Set(all.map(plain)), b = new Set(truth.map(plain));
      return a.size === all.length && a.size === b.size && [...a].every((x) => b.has(x));
    }
    default: throw new Error(`unknown answer type ${q.type}`);
  }
}

/** right, wrong or none (no usable answer: out of time, over the cap, failed, or no answer line). */
export function outcome(q, run, truth) {
  if (run.status !== "finished" || run.answer === undefined || run.answer === null) return "none";
  return judge(q, run.answer, truth) ? "right" : "wrong";
}

export function median(values) {
  const v = values.filter((x) => typeof x === "number" && Number.isFinite(x)).sort((a, b) => a - b);
  if (!v.length) return null;
  const m = v.length >> 1;
  return v.length % 2 ? v[m] : (v[m - 1] + v[m]) / 2;
}

function group(runs) {
  const n = (o) => runs.filter((r) => r.outcome === o).length;
  const usage = (k) => median(runs.map((r) => r.usage?.[k]));
  const costs = runs.map((r) => r.usage?.cost_usd).filter((c) => typeof c === "number");
  return {
    runs: runs.length, right: n("right"), wrong: n("wrong"), none: n("none"),
    median_new_tokens: usage("new_tokens"), median_total_tokens: usage("total_tokens"), median_output_tokens: usage("output_tokens"),
    runs_without_token_report: runs.filter((r) => !r.usage).length,
    median_seconds: median(runs.map((r) => r.seconds)), cost_usd: costs.length ? costs.reduce((a, b) => a + b, 0) : null,
    reasons_for_none: runs.filter((r) => r.outcome === "none").reduce((m, r) => { const k = r.status === "finished" ? "no answer line" : r.status; m[k] = (m[k] ?? 0) + 1; return m; }, {}),
    flagged: runs.filter((r) => r.flags?.length).length,
  };
}

/** One table over the runs of one or both modes. */
export function score({ questions, truth, runs, about }) {
  const judged = runs.map((r) => ({ ...r, outcome: outcome(questions.find((q) => q.id === r.question), r, truth[r.question]) }));
  const modes = [...new Set(judged.map((r) => r.mode))].sort();
  const totals = Object.fromEntries(modes.map((m) => [m, group(judged.filter((r) => r.mode === m))]));
  const rows = questions.filter((q) => judged.some((r) => r.question === q.id)).map((q) => ({
    id: q.id, kind: q.kind, ...Object.fromEntries(modes.map((m) => [m, group(judged.filter((r) => r.mode === m && r.question === q.id))])),
  }));
  return { about, modes, totals, questions: rows, runs: judged };
}

const show = (n, digits = 0) => (n === null || n === undefined ? "–" : n.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits }));

export function markdown(s) {
  const lines = ["# Results", ""];
  for (const [k, v] of Object.entries(s.about)) lines.push(`- ${k}: ${v}`);
  lines.push("", "New tokens: input that was not read from a cache, input written to a cache, and output. All tokens: the same and what was read from a cache.",
    "Medians are over every run that reported a number, also runs without a right answer.", "",
    "## Totals", "", "| Mode | Runs | Right | Wrong | No answer | Median new tokens | Median all tokens | Median seconds | Cost, USD |", "|---|---|---|---|---|---|---|---|---|");
  for (const m of s.modes) {
    const t = s.totals[m];
    lines.push(`| ${m} | ${t.runs} | ${t.right} | ${t.wrong} | ${t.none} | ${show(t.median_new_tokens)} | ${show(t.median_total_tokens)} | ${show(t.median_seconds, 1)} | ${show(t.cost_usd, 2)} |`);
  }
  lines.push("", "## Per question", "", "Right / wrong / no answer, then medians.", "",
    `| Question | Kind | ${s.modes.map((m) => `${m}: R/W/N | ${m}: new tokens | ${m}: seconds`).join(" | ")} |`, `|---|---|${s.modes.map(() => "---|---|---|").join("")}`);
  for (const q of s.questions) lines.push(`| ${q.id} | ${q.kind} | ${s.modes.map((m) => `${q[m].right}/${q[m].wrong}/${q[m].none} | ${show(q[m].median_new_tokens)} | ${show(q[m].median_seconds, 1)}`).join(" | ")} |`);
  const notes = s.modes.flatMap((m) => {
    const t = s.totals[m], out = [];
    if (t.none) out.push(`- ${m}: no answer because of ${Object.entries(t.reasons_for_none).map(([k, n]) => `${k} (${n})`).join(", ")}.`);
    if (t.runs_without_token_report) out.push(`- ${m}: ${t.runs_without_token_report} of ${t.runs} runs reported no tokens.`);
    if (t.flagged) out.push(`- ${m}: ${t.flagged} runs are flagged. Read their raw logs before you trust them (see \`flags\` in the JSON file).`);
    return out;
  });
  if (notes.length) lines.push("", "## Notes", "", ...notes);
  return lines.join("\n") + "\n";
}
