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
 * The head the pause after the block that played belongs to: the first one left after the blocks that take no time have
 * left. The queue plays that head or waits for its take, so a later ready block must not choose the pause.
 */
export function audibleHead(heads: readonly string[], skipped: (id: string) => boolean): string | null {
  return dropSkipped(heads, skipped)[0] ?? null;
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
