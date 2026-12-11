import type { Block, BlockState } from "./speech";

/** A voicing run the editor follows: `ids` is the explicit scope it asked for, `suffix` the blocks from a Listen-from-here
 * boundary on, and `forced` re-voices blocks that are already ready instead of only those still to voice. */
export type SynthRun = { ids?: readonly string[] | null; suffix?: readonly string[] | null; forced?: boolean };

/** Whether `block` is part of the run: the scope the run asked for, narrowed to the blocks still to voice unless it is
 * forced. A forced run still leaves an approved block alone — the backend protects the approved take — so its row must not
 * offer to cancel a job that does not voice it. */
export function runCovers(run: SynthRun, block: Pick<Block, "id" | "review">, state: BlockState): boolean {
  const unvoiced = state === "pending" || state === "stale" || state === "failed";
  // The backend protects an approved take only while its block is ready: an approval given before voicing does not stop
  // a forced run from voicing the pending block. A skipped block is not voiced by any run.
  const approved = block.review === "approved" && state === "ready";
  if (state === "skipped") return false;
  if (run.ids != null) return run.ids.includes(block.id);
  if (run.suffix != null) return run.suffix.includes(block.id) && (run.forced ? !approved : unvoiced);
  return run.forced ? !approved : unvoiced;
}
