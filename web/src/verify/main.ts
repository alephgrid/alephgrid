// The public receipt page, /verify/r/<hash> (docs/SECURITY.md, "Public receipt page"). No
// sign-in and none of the app: it asks /api/verify/<hash> for the receipt and the log's
// material, checks the proofs and signatures here, and says plainly what it checked and what
// it takes on the server's word.

import "./verify.css";
import type { PublicCheckpoint, PublicVerification } from "../protocol";
import { bytes, hasEd25519, leafHash, parseNote, parseVerifierKey, rootFromInclusion, same, verifyConsistency, verifyCosigned, verifySigned, type Note } from "./check";
import { anchorLine, witnessLine } from "./words";

type Child = Node | string | null | undefined | false;
function h(tag: string, attrs: Record<string, string> = {}, ...kids: Child[]): HTMLElement {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  for (const k of kids) if (k) e.append(k);
  return e;
}

/** A check's outcome: passed, failed, or could not run here. */
type State = "ok" | "fail" | "skip";
type Check = { state: State; title: string; text: string };

const root = document.getElementById("verify")!;
const utc = (ms: number) => new Date(ms).toISOString().replace("T", " ").replace(/\.\d+Z$/, " UTC");

function show(...kids: Child[]): void {
  root.replaceChildren(...kids.filter((k): k is Node | string => !!k));
}

function notFound(): void {
  document.title = "Receipt not found · Alephgrid";
  show(h("p", { class: "vr-label" }, "Receipt check"),
    h("h1", { class: "vr-verdict fail" }, "No public receipt has this address."),
    h("p", {}, "The link may be cut short or mistyped. Some receipts are not public: an agent's reads, for instance. Ask whoever sent the link for the full receipt hash."));
}

async function checkpointNote(cp: PublicCheckpoint | undefined, signer: ReturnType<typeof parseVerifierKey>, ed: boolean): Promise<{ note: Note | null; signed: State }> {
  const note = cp ? parseNote(cp.note) : null;
  if (!note || !signer || note.origin !== signer.name || note.size !== cp!.size) return { note, signed: "fail" };
  if (!ed) return { note, signed: "skip" };
  return { note, signed: (await verifySigned(note, signer)) ? "ok" : "fail" };
}

async function run(): Promise<void> {
  const hash = location.pathname.replace(/\/+$/, "").split("/").pop() ?? "";
  if (!/^[0-9a-f]{64}$/.test(hash)) { notFound(); return; }
  let res: Response;
  try { res = await fetch(`/api/verify/${hash}`, { cache: "no-store" }); } catch {
    show(h("h1", { class: "vr-verdict fail" }, "The check could not run: the server did not answer.")); return;
  }
  if (res.status === 429) { show(h("h1", { class: "vr-verdict fail" }, "Too many checks from this network. Wait a minute and reload.")); return; }
  if (!res.ok) { notFound(); return; }
  const v = (await res.json()) as PublicVerification;
  const r = v.receipt;
  const ed = await hasEd25519();
  const checks: Check[] = [];

  // 1. The log entry is this receipt's: its hash, number, time and kind.
  let entry: Record<string, unknown> = {};
  try { entry = JSON.parse(v.leaf); } catch { /* checked below */ }
  const entryOk = entry.hash === hash && entry.seq === r.seq && entry.kind === r.kind && entry.at_ms === r.at_ms;
  checks.push({ state: entryOk ? "ok" : "fail", title: "Log entry",
    text: entryOk ? "The log entry names this receipt's hash, number, time and kind." : "The log entry does not match this receipt." });

  // 2. The entry is in the tree of the latest checkpoint, and that checkpoint is signed.
  const logKey = v.log_key ? parseVerifierKey(v.log_key.verifier_key) : null;
  const latest = await checkpointNote(v.checkpoint, logKey, ed);
  let included: State = "skip";
  if (v.checkpoint && v.inclusion && latest.note) {
    const got = await rootFromInclusion(await leafHash(v.leaf), v.inclusion.from, v.inclusion.size, v.inclusion.proof.map(bytes));
    included = entryOk && v.inclusion.from === r.seq - 1 && v.inclusion.size === latest.note.size && !!got && same(got, bytes(latest.note.root)) ? "ok" : "fail";
    checks.push({ state: included, title: "Inclusion",
      text: included === "ok" ? `This browser hashed the entry and its proof up to the root of checkpoint ${v.checkpoint.size.toLocaleString()}, and the roots match.` : "The inclusion proof does not lead to the checkpoint's root." });
  } else {
    checks.push({ state: "skip", title: "Inclusion", text: v.checkpoint ? "No published checkpoint holds this receipt yet. Check again later." : "The server publishes no checkpoint yet." });
  }
  if (v.checkpoint) {
    checks.push({ state: latest.signed, title: "Checkpoint signature",
      text: latest.signed === "ok" ? `Checkpoint ${v.checkpoint.size.toLocaleString()} (${utc(v.checkpoint.at_ms)}) is signed with the log key.`
        : latest.signed === "skip" ? "This browser cannot check Ed25519 signatures, so the checkpoint's signature was not checked here. Use a current browser or `alephgrid receipts verify-proof`."
        : "The checkpoint's signature does not check with the log key." });
  }

  // 3. The log as it stood when the receipt was first checkpointed is a prefix of today's.
  let consistent: State = "skip";
  if (v.first_checkpoint && v.consistency && latest.note) {
    const first = await checkpointNote(v.first_checkpoint, logKey, ed);
    const ok = !!first.note && first.signed !== "fail" && v.consistency.from === first.note.size && v.consistency.size === latest.note.size
      && await verifyConsistency(first.note.size, latest.note.size, bytes(first.note.root), bytes(latest.note.root), v.consistency.proof.map(bytes));
    consistent = ok ? "ok" : "fail";
    checks.push({ state: consistent, title: "Not rewritten",
      text: ok ? `The log at checkpoint ${v.first_checkpoint.size.toLocaleString()}, the first to hold this receipt (${utc(v.first_checkpoint.at_ms)}), is a prefix of the log today: entries were only added since.${first.signed === "skip" ? " Its signature was not checked here." : ""}`
        : "The log's history does not check out: the log may have been rewritten since this receipt." });
  } else if (included === "ok") {
    consistent = "ok";
    checks.push({ state: "ok", title: "Not rewritten", text: "The latest checkpoint is the first to hold this receipt, so there is no later history to compare yet." });
  }

  // 4. Witnesses that cosigned the latest checkpoint.
  const witnessRows: HTMLElement[] = [];
  let cosigned = 0;
  for (const w of v.witnesses) {
    const key = parseVerifierKey(w.key);
    const t = latest.note && key && ed ? await verifyCosigned(latest.note, key) : null;
    if (t !== null) cosigned++;
    witnessRows.push(h("li", {}, h("span", { class: "vr-mono" }, w.name), " ",
      t !== null ? `cosigned at ${utc(t * 1000)}, checked here.` : !ed ? "not checked: this browser lacks Ed25519." : "no valid cosignature on this checkpoint."));
  }
  if (v.witness_quorum > 0 && latest.note) {
    checks.push({ state: !ed ? "skip" : cosigned >= v.witness_quorum ? "ok" : "fail", title: "Witnesses",
      text: `${cosigned} of the ${v.witness_quorum} witness cosignature${v.witness_quorum === 1 ? "" : "s"} the server requires checked here.` });
  }

  // The verdict: one plain line.
  const failed = checks.some((c) => c.state === "fail");
  let verdict: string;
  let tone: "ok" | "fail" | "partial";
  if (!entryOk || included === "fail" || latest.signed === "fail") { verdict = "This receipt does not check out against the log."; tone = "fail"; }
  else if (consistent === "fail") { verdict = "This receipt is in the log, but the log's history does not check out: it may have been rewritten."; tone = "fail"; }
  else if (included === "skip") { verdict = "This receipt is recorded, but no published checkpoint holds it yet."; tone = "partial"; }
  else if (latest.signed === "skip") { verdict = "This receipt is in the log. This browser could not check the log's signature."; tone = "partial"; }
  else if (failed) { verdict = "This receipt is in the log and the log was not rewritten since, but a witness check failed."; tone = "partial"; }
  else { verdict = "This receipt is in the log and the log was not rewritten since."; tone = "ok"; }

  const sealed = tone === "ok" && r.kind === "change";
  const facts: Child[] = [];
  const fact = (k: string, ...val: Child[]) => facts.push(h("dt", {}, k), h("dd", {}, ...val));
  fact("What", r.kind_text);
  fact("Recorded", utc(r.at_ms));
  fact("Receipt number", h("span", { class: "vr-mono" }, `#${r.seq}`));
  fact("Signed by", r.signer.label);
  if (r.proposer) fact("Proposed by", r.proposer.label);
  if (r.names?.workbook) fact("Workbook", r.names.workbook);
  if (r.names?.tables.length) fact("Tables", r.names.tables.join(", "));
  if (r.commit) {
    const c = r.commit;
    fact("Target commit", h("span", { class: "vr-mono" }, `${c.target}${c.commit_id ? ` ${c.commit_id}` : ""}`),
      c.committed_at ? `, committed ${c.committed_at}` : "", c.log_position ? `, log position ${c.log_position}` : "", ` (${c.evidence})`, c.object ? `, ${c.object}` : "");
  }

  document.title = `${tone === "ok" ? "Receipt checked" : "Receipt check"} · Alephgrid`;
  const mark = (s: State) => h("span", { class: `vr-mark ${s}`, "aria-hidden": "true" }, s === "ok" ? "✓" : s === "fail" ? "✗" : "–");
  show(
    h("p", { class: "vr-label" }, "Receipt check"),
    h("div", { class: `vr-head${sealed ? " sealed" : ""}` }, sealed ? h("span", { class: "vr-seal", "aria-hidden": "true" }) : null,
      h("h1", { class: `vr-verdict ${tone}` }, verdict)),
    h("p", { class: "vr-summary" }, r.summary),
    h("dl", { class: "vr-facts" }, ...facts),
    h("section", {}, h("h2", {}, "The rule that applied"),
      r.rule.length ? h("ul", {}, ...r.rule.map((l) => h("li", {}, l))) : h("p", { class: "vr-muted" }, "This receipt names no approval rule."),
      r.names?.rule ? h("p", {}, "Rule name: ", r.names.rule) : null,
      r.rule_digest ? h("p", { class: "vr-muted" }, "Rule fingerprint: ", h("span", { class: "vr-mono" }, r.rule_digest)) : null),
    h("section", {}, h("h2", {}, "What this browser checked"),
      h("ul", { class: "vr-checks" }, ...checks.map((c) => h("li", { class: c.state }, mark(c.state), h("span", {}, h("strong", {}, c.title), " ", c.text, " ",
        h("span", { class: "vr-sr" }, c.state === "ok" ? "(passed)" : c.state === "fail" ? "(failed)" : "(not checked)")))))),
    h("section", {}, h("h2", {}, "Witnesses and anchors"),
      h("p", {}, witnessLine(v.witnesses.length, v.witness_quorum, cosigned, !!latest.note, ed)),
      witnessRows.length ? h("ul", {}, ...witnessRows) : null,
      h("p", {}, anchorLine(v.anchors_configured, v.anchors.length)),
      v.anchors.length ? h("p", { class: "vr-muted" }, "Sealed checkpoints that hold this receipt, stamped outside this server. This page lists them; check them with openssl ts or ots verify.") : null,
      v.anchors.length ? h("ul", {}, ...v.anchors.map((a) => h("li", {}, `${a.kind === "rfc3161" ? "Time-stamp" : "OpenTimestamps"} of checkpoint ${a.size.toLocaleString()} by `, h("span", { class: "vr-mono" }, a.service), `, ${a.state}, ${utc(a.at_ms)}.`))) : null),
    h("section", {}, h("h2", {}, "What this page takes on the server's word"),
      h("p", {}, "The browser checked that this receipt's hash, number, time and kind are in the signed log. The words above (what it records, the rule, the signer and the target commit) come from the receipt's body, which the server keeps and this page does not recompute. Labels like “Person 7F3A-21C9” stand for one party each and cannot be turned back into a name."),
      v.log_key ? h("p", {}, "The log key also comes from this server. Compare it with a copy you hold: ", h("span", { class: "vr-mono" }, v.log_key.verifier_key)) : null,
      h("p", {}, "To check without this server, ask for the proof file and run ", h("span", { class: "vr-mono" }, "alephgrid receipts verify-proof"), ".")),
    h("details", {}, h("summary", {}, "The log entry this browser hashed"),
      h("p", { class: "vr-muted" }, entry.ids !== undefined
        ? "It holds a salted fingerprint of the space, the workbook and the signer: no names and no ids. The salt stays with the receipt's holders."
        : "It holds random ids for the space, the workbook and the signer, never names."),
      h("pre", { class: "vr-mono" }, v.leaf)),
    h("p", { class: "vr-muted vr-foot" }, "Receipt ", h("span", { class: "vr-mono" }, r.hash)),
  );
}

run().catch(() => show(h("h1", { class: "vr-verdict fail" }, "The check could not run in this browser.")));
