// What Undo and Redo would do next, for the names on their buttons and menu items. The server
// keeps one log of everyone's changes (docs/COLLABORATION.md) and decides what an Undo takes
// back; this only remembers its answer to show it.

import { agentName } from "./agentwords";
import type { Rpc } from "./api";
import type { StepInfo } from "./protocol";
import { retireUndo } from "./ui";

/** Changes often come in runs: ask once they pause. */
const SETTLE_MS = 150;

export class UndoLog {
  private undo: StepInfo | null | undefined;
  private redo: StepInfo | null | undefined;
  private timer = 0;

  constructor(private rpc: Rpc, private changed: () => void,
    /** What the agent panel calls a step of an agent. */
    private words: (step: number) => { label: string; agent: string } | undefined) {}

  /** The workbook changed, or was just opened. */
  refresh(): void {
    window.clearTimeout(this.timer);
    this.timer = window.setTimeout(async () => {
      try {
        const { undo, redo } = await this.rpc.call("steps", { limit: 1 });
        this.undo = undo;
        this.redo = redo;
        if (undo) retireUndo(undo.last);
      } catch {
        // Not known: the buttons keep their plain names and still work.
        this.undo = this.redo = undefined;
      }
      this.changed();
    }, SETTLE_MS);
  }

  /** The step an Undo takes back; null when there is none, undefined while it is not known. */
  next(): number | null | undefined { return this.undo && this.undo.step; }

  stop(): void { window.clearTimeout(this.timer); }

  /** "Undo sort", or "Undo" while nothing is known. */
  name(redo: boolean): string {
    const step = redo ? this.redo : this.undo;
    const said = step?.agent ? this.words(step.step) : undefined;
    return `${redo ? "Redo" : "Undo"}${step ? step.agent ? ` ${said?.agent ?? agentName(step.agent)}’s change: ${plain(said?.label ?? step.label)}` : ` ${/^approved/i.test(step.label) ? step.label : plain(step.label)}` : ""}`;
  }

  /** Why there is nothing to undo (or redo), or false. */
  empty(redo: boolean): string | false {
    return (redo ? this.redo : this.undo) === null && (redo ? "Nothing to redo" : "Nothing of yours to undo");
  }
}

/** The server's name for a change it applied after a person approved it. */
const plain = (label: string): string => (/^approved change$/i.test(label) ? "the change you approved" : /^removal of repeated rows$/i.test(label) ? "remove duplicates" : label);

/** What an undo (or redo) did, for its message: "Edit undone". A step of an agent says whose it
 *  was: "Undid Claude Code's change: Add a total column". */
export function undoneText(label: string, redo: boolean, agent?: string | null): string {
  if (agent) return `${redo ? "Redid" : "Undid"} ${agent}’s change: ${plain(label)}`;
  const said = /^removal of repeated rows$/i.test(label) ? plain(label) : label;
  return `${said.charAt(0).toUpperCase()}${said.slice(1)} ${redo ? "redone" : "undone"}`;
}
