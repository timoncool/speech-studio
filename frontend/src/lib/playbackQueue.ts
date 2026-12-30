import { isCloudEngine } from "./engines";
import type { Block, BlockState } from "./speech";

/** What the queue does with the block at its head when nothing is sounding. */
export type QueueMove = "play" | "skip" | "wait" | "stop";

/** How long the queue looks at its head again while a voicing run may still give that block a take, ms. */
export const QUEUE_POLL_MS = 300;

/**
 * The move for the head of the queue: play it when its take is ready, drop it when the block is gone (deleted
 * elsewhere) or skipped, wait while a voicing run may still voice it, and stop the queue when nothing is coming.
 * Waiting has to keep a timer behind it: a head left with no move and no timer stops the queue for good.
 */
export function queueMove(head: { state: BlockState; hasTake: boolean } | null, jobRunning: boolean, existingOnly = false): QueueMove {
  if (!head || head.state === "skipped") return "skip";
  // hasTake means a current take, including one whose QC failed, never just an older active file.
  if ((head.state === "ready" || head.state === "failed") && head.hasTake) return "play";
  if (existingOnly) return "skip";
  return jobRunning ? "wait" : "stop";
}

/**
 * The queue without the heads that take no time: a skipped block, or one gone elsewhere, leaves before the pause to the
 * next audible block is measured, so that pause is waited once and not again for every hidden block in between.
 */
export function dropSkipped(heads: readonly string[], skipped: (id: string) => boolean): readonly string[] {
  let at = 0;
  while (at < heads.length && skipped(heads[at])) at++;
  return at === 0 ? heads : heads.slice(at);
}

/** A pause between two blocks being waited: its project length, when its wait began, and the speed the player runs at. */
export type PauseWait = { pause: number; began: number; rate: number };

/** Starts the clock of a pause between two blocks: `pause` is project time (what the scale shows), and the wait itself
 * runs as fast as the player's speed. */
export function startPause(pause: number, rate = 1): PauseWait {
  return { pause: Math.max(0, Math.round(pause)), began: Date.now(), rate: rate > 0 ? rate : 1 };
}

/**
 * What is left of a pause that began at `beganAt`, in project time: the wall time already waited counts at the speed the
 * player runs at, so a 2× listen hears the project's silence in half the real time. Never negative.
 */
export function pauseRemaining(ms: number, beganAt: number, now: number, rate = 1): number {
  return Math.max(0, Math.round(ms) - Math.max(0, now - beganAt) * (rate > 0 ? rate : 1));
}

/** The pause still owed now, in project time, for the hold or the timer that asks for it. */
export function pauseLeftNow(wait: PauseWait): number {
  return pauseRemaining(wait.pause, wait.began, Date.now(), wait.rate);
}

/** The project the transport and its scale describe: the autoplay run's read snapshot while it runs, the editor's copy
 * otherwise. When the run ends (or an edit to a covered take drops the snapshot), the editor's copy takes over again. */
export function playbackModel<T>(snapshot: T | null, editor: T | null): T | null {
  return snapshot ?? editor;
}

/** The block a skip step lands on within a session's own block order: the snapshot's order while an autoplay run owns
 * playback, so Next/Previous never jump into the editor's older copy. */
export function skipTarget(order: readonly string[], playing: string | null, step: 1 | -1): string | null {
  if (!order.length) return null;
  const at = playing ? order.indexOf(playing) : -1;
  const from = at < 0 ? (step === 1 ? -1 : order.length) : at;
  return order[from + step] ?? null;
}

/** A voicing run the editor follows: `ids` is the explicit scope it asked for, `suffix` the blocks from a Listen-from-here
 * boundary on, and `forced` re-voices blocks that are already ready instead of only those still to voice. */
export type SynthRun = { ids?: readonly string[] | null; suffix?: readonly string[] | null; forced?: boolean };

/** Whether `block` is part of the run: the scope the run asked for, narrowed to the blocks still to voice unless it is
 * forced. A forced run still leaves an approved block alone — the backend protects the approved take — so its row must not
 * offer to cancel a job that does not voice it. */
export function runCovers(
  run: SynthRun,
  block: Pick<Block, "id" | "review"> & Partial<Pick<Block, "active" | "takes" | "approved_take" | "approved_take_inferred" | "engine">>,
  state: BlockState,
  engine = block.engine,
): boolean {
  if (state === "skipped") return false;
  if (run.ids != null && !run.ids.includes(block.id)) return false;
  if (run.suffix != null && !run.suffix.includes(block.id)) return false;
  if (block.review === "approved") {
    const approved = block.active === undefined ? state === "ready" :
      block.active !== null && (block.approved_take ?? (block.approved_take_inferred ? null : block.active)) === block.active &&
      block.takes?.filter(take => take.n === block.active).length === 1;
    if (approved && (!run.forced || run.ids == null || (engine && isCloudEngine(engine)))) return false;
  }
  return run.ids != null || !!run.forced || state !== "ready";
}
