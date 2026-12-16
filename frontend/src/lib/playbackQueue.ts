import type { Block, BlockState } from "./speech";

/** A failed check still leaves a take to listen to. Export and synthesis use their own stricter rules. */
export function playableState(status: { state: BlockState; key: string } | undefined, take: { key: string } | null | undefined): boolean {
  return !!take && (status?.state === "ready" || (status?.state === "failed" && !!status.key && status.key === take.key));
}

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
  if (existingOnly) return head.hasTake && (head.state === "ready" || head.state === "failed") ? "play" : "skip";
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

/** A detached player can still reject play() or emit a media error after a seek or stop. */
export function handlePlaybackFailure<T>(
  player: T, active: T | null, reason: unknown, stop: () => void, report: (error: unknown) => void,
): void {
  if (player !== active || (reason instanceof DOMException && reason.name === "AbortError")) return;
  stop();
  report(reason);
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
