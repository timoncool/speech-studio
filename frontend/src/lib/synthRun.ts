import type { BlockState } from "./speech";

/** A voicing run the editor follows: `ids` is the scope it asked for (null — every block), and `forced` re-voices blocks
 * that are already ready instead of only those still to voice. */
export type SynthRun = { ids: readonly string[] | null; forced?: boolean };

/** Whether `id` is part of the run: a forced run covers every block it asked for, a plain one the blocks still to voice. */
export function runCovers(run: SynthRun, id: string, state: BlockState): boolean {
  if (run.ids !== null) return run.ids.includes(id);
  return run.forced ? true : state === "pending" || state === "stale" || state === "failed";
}
