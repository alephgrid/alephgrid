// What the SQL workspace keeps in this browser: the unsaved text and the runs of a workbook, for
// one person. Another person who signs in on the same browser does not get them, and signing out
// removes them.

const DRAFT = "alephgrid:sql-draft:", HISTORY = "alephgrid:sql-history:";

/** `user` is empty where there are no accounts. */
export const draftKeyOf = (workbook: string, user: string): string => DRAFT + (user ? `${user}:` : "") + workbook;
export const historyKeyOf = (workbook: string, user: string): string => HISTORY + (user ? `${user}:` : "") + workbook;

export function forgetSql(): void {
  try {
    for (const k of Object.keys(localStorage)) if (k.startsWith(DRAFT) || k.startsWith(HISTORY)) localStorage.removeItem(k);
  } catch { /* nothing is kept */ }
}
