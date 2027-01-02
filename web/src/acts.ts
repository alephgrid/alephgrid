// What the person did in this page, in their order: whether the change was saved, and each Undo and Redo. The server
// takes back the latest step it has. When an entry is refused it has none for it, and an Undo that was pressed before
// the person could know that would take back something older. So the page finds out what each one was meant for.

interface Act {
  /** Its place among all changes of this page (see `nextTurn`). */
  turn: number;
  what: "saved" | "refused" | "undo" | "redo";
  /** When the person was told that it was refused. */
  told: number;
}

export class Acts {
  private all: Act[] = [];

  note(what: Act["what"], turn: number, told = Infinity): void {
    if (this.all.some((x) => x.turn === turn)) return;
    this.all.push({ turn, what, told });
    if (this.all.length > 500) this.all.shift();
  }
  /** An Undo that the server refused: nothing was taken back. */
  drop(turn: number): void { this.all = this.all.filter((x) => x.turn !== turn); }

  /** Whether the Undo or Redo of this `turn` was meant for a change that was refused, which the person did not know
   *  when they pressed it. Asked when every change made before it is answered. */
  missed(turn: number): boolean {
    const done: Act[] = [], undone: Act[] = [];
    let meant: Act | undefined;
    for (const x of this.all.filter((a) => a.turn <= turn).sort((a, b) => a.turn - b.turn)) {
      if (x.what === "saved" || x.what === "refused") { done.push(x); undone.length = 0; continue; }
      const [from, to] = x.what === "undo" ? [done, undone] : [undone, done], open = (a?: Act) => a?.what === "refused" && a.told > x.turn;
      while (from.at(-1)?.what === "refused" && !open(from.at(-1))) from.pop();
      meant = from.pop();
      if (meant) to.push(meant);
      // After an entry there is nothing to make again, as far as the person knows.
      else if (x.what === "redo" && open(done.at(-1))) meant = done.at(-1);
    }
    return meant?.what === "refused";
  }
}
