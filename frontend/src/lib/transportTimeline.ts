/** A block as the player sees it: duration is null for a block without a take, `pauseAfter` is its own pause after it
 * (ms), `from` is where in the take's file the part the block keeps starts (a moved edge; unset for a whole take),
 * `skipped` is a hidden block, which never sounds, and `chapter` names the chapter it belongs to. */
export type TransportBlock = { id: string; speaker: string; text: string; duration: number | null; pauseAfter?: number | null; from?: number | null; skipped?: boolean; chapter?: string | null };

/** A block's place on the project's own scale: where it starts, how long it sounds, and the pause before the next. */
export type TimedBlock = { id: string; start: number; duration: number; pause: number };

export function playableOrder(blocks: readonly TransportBlock[], start: string, step: 1 | -1 = 1, continuous = true): string[] {
  const at = blocks.findIndex((b) => b.id === start);
  if (at < 0) return [];
  if (!continuous) return blocks[at].skipped || blocks[at].duration == null ? [] : [start];
  let first = at;
  while (blocks[first] && (blocks[first].skipped || blocks[first].duration == null)) first += step;
  if (!blocks[first]) return [];
  return blocks.slice(first).filter((b) => !b.skipped && b.duration != null).map((b) => b.id);
}

export type PauseSettings = { pause_same_ms: number; pause_switch_ms: number };

/** The export's minimum silence where one chapter ends and the next begins (the service's `CHAPTER_PAUSE_MS`): a written
 * pause larger than this stays as written — the minimum replaces it, it is not added to it. */
export const CHAPTER_PAUSE_MS = 2000;

/** The pause after `before` before `next`, ms: the block's own pause after it wins, else the project's pause by speaker,
 * and a chapter boundary keeps the export's minimum. */
export function pauseAfter(
  before: Pick<TransportBlock, "speaker" | "pauseAfter" | "chapter">,
  next: Pick<TransportBlock, "speaker" | "chapter"> | null,
  pauses: PauseSettings,
): number {
  const fallback = next && next.speaker !== before.speaker ? pauses.pause_switch_ms : pauses.pause_same_ms;
  let ms = Math.max(0, before.pauseAfter ?? fallback);
  if (next && (before.chapter ?? null) !== (next.chapter ?? null)) ms = Math.max(ms, CHAPTER_PAUSE_MS);
  return ms;
}

/** The project on one scale, the way a continuous player reads it: blocks in order, the project's pause after each
 * (a block's own pause after it wins, a negative one means the next block starts over it and adds nothing), with the
 * export's chapter minimum at a chapter boundary. With `continuous` off there are no pauses: the blocks follow each
 * other as the queue plays them. */
export function timelineOf(blocks: TransportBlock[], pauses: PauseSettings, continuous: boolean): { entries: TimedBlock[]; total: number } {
  const entries: TimedBlock[] = [];
  // A hidden block never sounds: the queue drops it before the pause to the next audible block is measured, so the scale
  // leaves it out too — its speaker must not choose the pause, and its take must not take time.
  const heard = blocks.filter((b) => !b.skipped && (!continuous || b.duration != null));
  let at = 0;
  for (let i = 0; i < heard.length; i++) {
    const b = heard[i];
    const duration = b.duration ?? 0;
    const next = heard[i + 1];
    const pause = !continuous || !next || duration === 0 ? 0 : pauseAfter(b, next, pauses) / 1000;
    entries.push({ id: b.id, start: at, duration, pause });
    at += duration + pause;
  }
  return { entries, total: at };
}

/** Where the player's own clock stands while the pause before `entry` runs: the block comes as close as the pause
 * drains, so the project's slider keeps moving between two blocks. */
export function pausePosition(entry: TimedBlock, leftMs: number): number {
  return Math.max(0, entry.start - Math.max(0, leftMs) / 1000);
}

/** Where a seek to a moment of the project lands: the block, how far into it, and how much of the pause after it is
 * left when the moment fell into that pause (0 inside the block itself). */
export type SeekHit = { id: string; offset: number; pauseLeft: number };

/** The block a moment of the project falls in; a moment in the pause after a block keeps what is left of that pause, so
 * the next block starts where the sought position says instead of after the whole pause again. A moment past the end
 * lands at the end of the last block that sounds — a hidden trailing block has no take and is not the project's end —
 * and null means there is nothing at all to land on. */
export function seekProject(entries: TimedBlock[], moment: number): SeekHit | null {
  const at = Math.max(0, Number(moment) || 0);
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    if (at < e.start || at >= e.start + e.duration + e.pause) continue;
    if (at < e.start + e.duration) return { id: e.id, offset: at - e.start, pauseLeft: 0 };
    return { id: e.id, offset: e.duration, pauseLeft: e.start + e.duration + e.pause - at };
  }
  for (let i = entries.length - 1; i >= 0; i--) {
    if (entries[i].duration > 0) return { id: entries[i].id, offset: entries[i].duration, pauseLeft: 0 };
  }
  return null;
}
