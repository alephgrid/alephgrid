// Refresh all: every connected Table and every kept result the person may refresh, one after
// another, and one message at the end.
import { toast } from "./ui";

export interface Refreshable {
  name: string;
  /** Null when it was read again, or why not; a throw is a reason too. */
  run(): Promise<string | null>;
}

let running = false;

export async function refreshAll(all: Refreshable[], skipped: string[], say: (text: string | null) => void): Promise<void> {
  if (running) { toast("A refresh is running already"); return; }
  if (!all.length) {
    toast(skipped.length ? `Nothing was refreshed. ${left(skipped)}` : "This workbook has nothing to refresh: no connected tables, and no results kept from a query or a pivot.");
    return;
  }
  running = true;
  const failed: { name: string; why: string }[] = [];
  try {
    for (const [i, one] of all.entries()) {
      say(`Refreshing ${one.name}, ${i + 1} of ${all.length}…`);
      let why: string | null;
      try { why = await one.run(); } catch (e) { why = (e as Error).message; }
      if (why !== null) failed.push({ name: one.name, why });
    }
  } finally { running = false; say(null); }
  const good = all.length - failed.length;
  const parts = [good ? `${good} of ${all.length} refreshed` : "Nothing was refreshed", failed.length ? `Not refreshed: ${failed.map((f) => (f.why ? `${f.name} (${f.why.replace(/\.$/, "")})` : f.name)).join("; ")}` : "", skipped.length ? left(skipped) : ""];
  toast(`${parts.filter(Boolean).join(". ").replace(/\.$/, "")}.`, failed.length ? "error" : "success", failed.length ? 12_000 : skipped.length ? 8000 : 4000);
}

const left = (names: string[]) => `Changed by hand, so left as they are: ${names.join(", ")}. Refresh them one by one.`;
