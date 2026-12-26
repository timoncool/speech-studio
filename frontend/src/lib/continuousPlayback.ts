import type { Block, SpeechProject, Take } from "./speech";

/** A failed QC check still has audio. A failed synthesis can leave an unrelated older take active. */
export function currentPlaybackTake(project: SpeechProject, block: Block | null | undefined): Take | null {
  if (!playable(block)) return null;
  const status = project.status?.[block.id];
  if (!status?.key || (status.state !== "ready" && status.state !== "failed")) return null;
  const take = block.takes.find((candidate) => candidate.n === block.active);
  if (!take?.file.trim() || take.key !== status.key || !(take.duration > 0)) return null;
  if (take.cut && !(take.cut[1] > take.cut[0])) return null;
  const qc = take.qc;
  if (status.state === "failed" && !(qc && (qc.passed === false || qc.similar === false || qc.issues.length > 0))) return null;
  return take;
}

/** The key the continuous player's setting is kept under: "1" runs the book as one, "0" plays block by block. */
export const CONTINUOUS_KEY = "speech.continuous";

type Reader = { getItem: (key: string) => string | null };
type Writer = { setItem: (key: string, value: string) => void };

/** The cause of a storage failure as the editor shows it, so a window without working storage is not silently off. */
function cause(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * Whether the player runs the book as one, and why the window could not tell: a storage that refuses the read is said,
 * not silently read as off — the setting then lasts for the session, and the reader learns why.
 */
export function readContinuous(storage: () => Reader): { on: boolean; error: string | null } {
  try {
    return { on: storage().getItem(CONTINUOUS_KEY) === "1", error: null };
  } catch (e) {
    return { on: false, error: cause(e) };
  }
}

/** Keeps the setting; the failure to keep it comes back instead of being swallowed, the toggle still applying today. */
export function writeContinuous(storage: () => Writer, on: boolean): string | null {
  try {
    storage().setItem(CONTINUOUS_KEY, on ? "1" : "0");
    return null;
  } catch (e) {
    return cause(e);
  }
}

/** A block the window still has and shows: a queued block that was deleted or hidden meanwhile does not sound. */
export function playable(block: Block | null | undefined): block is Block {
  return !!block && !block.hidden;
}

/** The live block with that id, or null when the window deleted it. */
export function liveBlock(live: SpeechProject | null, id: string): Block | null {
  if (!live) return null;
  for (const chapter of live.chapters) {
    const block = chapter.blocks.find((b) => b.id === id);
    if (block) return block;
  }
  return null;
}

/**
 * The autoplay run's snapshot with the blocks the window edited meanwhile taken from its own copy: the reader's trim,
 * visibility or voice on such a block is what sounds, while every block it did not touch keeps the job's fresh take the
 * run read (the editor's copy may still predate that take). A block deleted meanwhile is left to the queue, which skips it.
 */
export function withLiveBlocks(snapshot: SpeechProject, live: SpeechProject, ids: ReadonlySet<string>): SpeechProject {
  if (!ids.size) return snapshot;
  const liveById = new Map(live.chapters.flatMap((chapter) => chapter.blocks.map((b) => [b.id, b] as const)));
  const status = snapshot.status ? { ...snapshot.status } : undefined;
  for (const id of ids) {
    // The run's eligibility comes from the status the live copy has for the block, not from the snapshot's: a block the
    // window hid or re-voiced is no longer the ready block the run read.
    if (!status) break;
    const entry = live.status?.[id];
    if (entry) status[id] = entry;
    else delete status[id];
  }
  return {
    ...snapshot,
    ...(status ? { status } : {}),
    chapters: snapshot.chapters.map((chapter) => ({
      ...chapter,
      // A block the window deleted has no live copy to stand in: it leaves the model too, so the scale and every seek
      // over it describe what can still sound.
      blocks: chapter.blocks.flatMap((block) => {
        if (!ids.has(block.id)) return [block];
        const mine = liveById.get(block.id);
        return mine ? [mine] : [];
      }),
    })),
  };
}

/** The blocks whose playback data differs between the run's snapshot and the window's copy: the edits that landed while
 * the snapshot was being read, and that must ride along with it instead of being replaced by the older read. */
export function changedBlocks(snapshot: SpeechProject, live: SpeechProject): ReadonlySet<string> {
  const ids = new Set<string>();
  const liveById = new Map<string, Block>();
  for (const chapter of live.chapters) for (const block of chapter.blocks) liveById.set(block.id, block);
  for (const chapter of snapshot.chapters) {
    for (const block of chapter.blocks) {
      const mine = liveById.get(block.id);
      if (!mine) { ids.add(block.id); continue; }
      if (
        block.text !== mine.text ||
        snapshot.status?.[block.id]?.key !== live.status?.[block.id]?.key ||
        snapshot.status?.[block.id]?.state !== live.status?.[block.id]?.state ||
        JSON.stringify(block.takes) !== JSON.stringify(mine.takes) ||
        block.active !== mine.active ||
        block.pinned !== mine.pinned ||
        block.hidden !== mine.hidden ||
        block.pause_ms !== mine.pause_ms ||
        (block.voice ?? null) !== (mine.voice ?? null)
      ) ids.add(block.id);
    }
  }
  return ids;
}

/**
 * The first block of the run's own order after `from` that the live editor still offers: a hidden or deleted queued block
 * is skipped instead of sounding from the snapshot. Without a live copy yet, the run's snapshot stays the source.
 */
export function nextPlayable(order: readonly string[], from: number, live: SpeechProject | null): string | null {
  for (let i = Math.max(0, from); i < order.length; i++) {
    const id = order[i];
    if (!live) return id;
    if (playable(liveBlock(live, id))) return id;
  }
  return null;
}

/** The block a backward step lands on: symmetric to `nextPlayable`, so Previous crosses an excluded block instead of
 * restarting the one that sounds. */
export function prevPlayable(order: readonly string[], from: number, live: SpeechProject | null): string | null {
  for (let i = Math.min(from, order.length - 1); i >= 0; i--) {
    const id = order[i];
    if (!live) return id;
    if (playable(liveBlock(live, id))) return id;
  }
  return null;
}
