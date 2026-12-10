import type { BlockState } from "./speech";

/** What the queue does with the block at its head when nothing is sounding. */
export type QueueMove = "play" | "skip" | "wait" | "stop";

/** How long the queue looks at its head again while a voicing run may still give that block a take, ms. */
export const QUEUE_POLL_MS = 300;

/**
 * The move for the head of the queue: play it when its take is ready, drop it when the block is gone (deleted
 * elsewhere) or skipped, wait while a voicing run may still voice it, and stop the queue when nothing is coming.
 * Waiting has to keep a timer behind it: a head left with no move and no timer stops the queue for good.
 */
export function queueMove(head: { state: BlockState; hasTake: boolean } | null, jobRunning: boolean): QueueMove {
  if (!head || head.state === "skipped") return "skip";
  if (head.state === "ready" && head.hasTake) return "play";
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

/**
 * The waits a pause between two blocks is timed in: the parts add up to exactly the pause, so the heard silence keeps
 * the length the displayed scale shows, and a pause held and resumed keeps what is left of it.
 */
export function gapSlices(ms: number, slice: number): number[] {
  const whole = Math.max(0, Math.round(ms));
  const step = Math.max(1, Math.floor(slice));
  const parts: number[] = [];
  for (let left = whole; left > 0; left -= step) parts.push(Math.min(left, step));
  return parts;
}
