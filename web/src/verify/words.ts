// What the public receipt page says about witnesses and public anchors (docs/SECURITY.md,
// "Public receipt page"). Not configured, configured with nothing yet, and present are three
// different answers; the page never shows a bare zero that reads as if they exist.
// No imports: the page and node's test run (check.test.mjs) load this file as it is.

/** The witness line. `configured`: witness keys the server lists; `quorum`: cosignatures it
 *  requires; `cosigned`: valid cosignatures on the latest checkpoint checked here;
 *  `checkpoint`: a published checkpoint exists; `canCheck`: this browser has Ed25519. */
export function witnessLine(configured: number, quorum: number, cosigned: number, checkpoint: boolean, canCheck: boolean): string {
  if (configured === 0) return "Witnesses: not configured. No outside witness cosigns this server's checkpoints.";
  const set = `${configured} configured${quorum > 0 ? `, ${quorum} required` : ", none required"}`;
  if (!checkpoint) return `Witnesses: ${set}. The server publishes no checkpoint yet, so none has cosigned one.`;
  if (!canCheck) return `Witnesses: ${set}. This browser cannot check their cosignatures.`;
  if (cosigned === 0) return `Witnesses: ${set}. None has cosigned the latest checkpoint yet.`;
  return `Witnesses: ${set}. ${cosigned} cosigned the latest checkpoint, checked here.`;
}

/** The anchor line. `configured`: the server sends sealed checkpoints to a time-stamping
 *  authority or OpenTimestamps; `anchored`: anchors of sealed checkpoints that hold this
 *  receipt. */
export function anchorLine(configured: boolean, anchored: number): string {
  if (anchored > 0) return `Anchors: ${anchored} public anchor${anchored === 1 ? "" : "s"} of sealed checkpoints that hold this receipt.`;
  if (!configured) return "Anchors: not configured. This server does not stamp its checkpoints outside itself.";
  return "Anchors: configured, but no sealed checkpoint that holds this receipt is anchored yet. Check again later.";
}
