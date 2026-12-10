/** A block as the player sees it: duration is null for a block without a take, `pauseAfter` is its own pause after it
 * (ms), and `from` is where in the take's file the part the block keeps starts (a moved edge; unset for a whole take). */
export type TransportBlock = { id: string; speaker: string; text: string; duration: number | null; pauseAfter?: number | null; from?: number | null };

/** A block's place on the project's own scale: where it starts, how long it sounds, and the pause before the next. */
export type TimedBlock = { id: string; start: number; duration: number; pause: number };

export type PauseSettings = { pause_same_ms: number; pause_switch_ms: number };

/** The project on one scale, the way a continuous player reads it: blocks in order, the project's pause after each
 * (a block's own pause after it wins, a negative one means the next block starts over it and adds nothing). With
 * `continuous` off there are no pauses: the blocks follow each other as the queue plays them. */
export function timelineOf(blocks: TransportBlock[], pauses: PauseSettings, continuous: boolean): { entries: TimedBlock[]; total: number } {
  const entries: TimedBlock[] = [];
  let at = 0;
  for (let i = 0; i < blocks.length; i++) {
    const b = blocks[i];
    const duration = b.duration ?? 0;
    const next = blocks[i + 1];
    const own = (next ? b : null)?.pauseAfter;
    const fallback = next && next.speaker !== b.speaker ? pauses.pause_switch_ms : pauses.pause_same_ms;
    const pause = !continuous || !next || duration === 0 ? 0 : Math.max(0, own ?? fallback) / 1000;
    entries.push({ id: b.id, start: at, duration, pause });
    at += duration + pause;
  }
  return { entries, total: at };
}

/** The block a moment of the project falls in, and how far into that block it is; a moment past the end gives null. */
export function seekProject(entries: TimedBlock[], at: number): { id: string; offset: number } | null {
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    if (at >= e.start && at < e.start + e.duration + e.pause) return { id: e.id, offset: Math.min(at - e.start, e.duration) };
  }
  return entries.length ? { id: entries[entries.length - 1].id, offset: entries[entries.length - 1].duration } : null;
}
