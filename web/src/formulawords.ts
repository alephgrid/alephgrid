// What is wrong with a formula, in the words of a person who writes one.

import { builtinFunctions } from "./catalog";

const OPERATOR = /[+\-*/^&<>=:]/;

/** Why a formula was refused; `position` is where the reader stopped, in characters of `text`. */
export function refusedFormula(text: string, position: number, message: string): string {
  const chars = [...text], before = chars.slice(0, position).join("").trimEnd(), rest = chars.slice(position).join("").trimStart();
  const last = before.slice(-1), next = /^(<=|>=|<>|"|[\p{L}\p{N}_.$]+|.)/u.exec(rest)?.[0] ?? "";
  const what = () => {
    if (/closing '"'/.test(message)) return 'a closing " is missing';
    if (/RightBrace/.test(message)) return "a closing } is missing";
    if (/expected RightParenthesis/.test(message)) return !next ? "a closing ) is missing" : next === ";" ? "write a comma between values, not ;" : `a comma or a closing ) is missing before ${next}`;
    if (/after the end of the formula/.test(message)) return next === ")" ? "there is one ) too many" : next === "%" ? "there is one % too many" : `a sign such as + or a comma is missing before ${next}`;
    if (/^(Unexpected|A value is missing)/.test(message)) {
      if (!next) return before === "=" ? "there is nothing after =" : last === ":" ? "the end of the range is missing after :" : `a value is missing after ${last}`;
      if (last === "=" && before.length === 1) return `a formula cannot begin with ${next}`;
      if (OPERATOR.test(last) || last === "(" || last === ",") return `a value is missing between ${last} and ${next}`;
      return `${next} does not belong there`;
    }
    return message.replace(/\.$/, "");
  };
  return `Formula not saved: ${what()}. Correct it, or press Escape to discard it.`;
}

/** The formula with the brackets that are still open at its end closed, or as it is when none is.
 *  Brackets in texts, in quoted sheet names and in column names do not count. */
export function closeBrackets(formula: string): string {
  if (!formula.trimStart().startsWith("=")) return formula;
  let open = "", quote = "";
  for (let i = 0; i < formula.length; i++) {
    const c = formula[i], inside = open.slice(-1);
    if (quote) { if (c === quote) quote = ""; continue; }
    if (inside === "]") {
      // A column's name: only brackets mean something, and an apostrophe takes the next one as text.
      if (c === "'") i++; else if (c === "[") open += "]"; else if (c === "]") open = open.slice(0, -1);
    } else if (c === '"' || c === "'") quote = c;
    else if (c === "(") open += ")";
    else if (c === "[") open += "]";
    // One too many, or the wrong one: that is another fault.
    else if (c === ")" || c === "]") { if (inside !== c) return formula; open = open.slice(0, -1); }
  }
  return quote ? formula : formula + [...open].reverse().join("");
}

/** The function a wrong name was meant for: one letter more, less, other or swapped. */
function meant(name: string): string | undefined {
  const near = (a: string, b: string) => {
    let i = 0, j = 0;
    while (i < a.length && a[i] === b[i]) i++;
    while (j < a.length - i && j < b.length - i && a[a.length - 1 - j] === b[b.length - 1 - j]) j++;
    const x = a.slice(i, a.length - j), y = b.slice(i, b.length - j);
    return (x.length <= 1 && y.length <= 1) || (x.length === 2 && y === x[1] + x[0]);
  };
  return name.length < 3 ? undefined : builtinFunctions.find((f) => near(name, f.name))?.name;
}

/** What an error value in a cell means. */
export function errorWords(code: string, message = ""): string {
  const unknown = /^Invalid function: (.+)$/.exec(message)?.[1];
  if (unknown) { const other = meant(unknown.toUpperCase()); return `There is no function named “${unknown.toUpperCase()}”.${other ? ` Did you mean ${other}?` : ""}`; }
  if (code === "#DIV/0!" && /^Divide by 0$/.test(message)) return "The formula divides by zero or by an empty cell.";
  if (code === "#REF!" && /^Wrong reference$/.test(message)) return "The formula refers to a cell or a sheet that is not there.";
  return message || "The formula gives an error.";
}
