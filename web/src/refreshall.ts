// Refresh all: every connected Table and every kept result the person may refresh, one after
// another, and one message at the end.
import { toast } from "./ui";

export interface Refreshable {
  name: string;
  /** True when it was read again. */
  run(): Promise<boolean>;
}

let running = false;

export async function refreshAll(all: Refreshable[], skipped: string[], say: (text: string | null) => void): Promise<void> {
  if (running) { toast("A refresh is running already"); return; }
  if (!all.length) {
    toast(skipped.length ? `Nothing was refreshed. ${left(skipped)}` : "This workbook has nothing to refresh: no connected tables, and no results kept from a query or a pivot.");
    return;
  }
  running = true;
  const failed: string[] = [];
  try {
    for (const [i, one] of all.entries()) {
      say(`Refreshing ${one.name}, ${i + 1} of ${all.length}…`);
      let done = false;
      try { done = await one.run(); } catch { /* named at the end */ }
      if (!done) failed.push(one.name);
    }
  } finally { running = false; say(null); }
  const good = all.length - failed.length;
  const parts = [good ? `${good} of ${all.length} refreshed` : "Nothing was refreshed", failed.length ? `Not refreshed: ${failed.join(", ")}` : "", skipped.length ? left(skipped) : ""];
  toast(`${parts.filter(Boolean).join(". ").replace(/\.$/, "")}.`, failed.length ? "error" : "success", failed.length || skipped.length ? 8000 : 4000);
}

const left = (names: string[]) => `Changed by hand, so left as they are: ${names.join(", ")}. Refresh them one by one.`;
