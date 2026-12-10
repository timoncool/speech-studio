import type { BlockState } from "./speech";

/** A voicing run the editor follows: `ids` is the explicit scope it asked for, `suffix` the blocks from a Listen-from-here
 * boundary on, and `forced` re-voices blocks that are already ready instead of only those still to voice. */
export type SynthRun = { ids?: readonly string[] | null; suffix?: readonly string[] | null; forced?: boolean };

/** Whether `id` is part of the run: the scope the run asked for, narrowed to the blocks still to voice unless it is forced. */
export function runCovers(run: SynthRun, id: string, state: BlockState): boolean {
  const unvoiced = state === "pending" || state === "stale" || state === "failed";
  if (run.ids != null) return run.ids.includes(id);
  if (run.suffix != null) return run.suffix.includes(id) && (run.forced || unvoiced);
  return run.forced ? true : unvoiced;
}
