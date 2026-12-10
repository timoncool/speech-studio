import type { Block, SpeechProject } from "./speech";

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
  return {
    ...snapshot,
    chapters: snapshot.chapters.map((chapter) => ({
      ...chapter,
      blocks: chapter.blocks.map((block) => (ids.has(block.id) ? liveBlock(live, block.id) ?? block : block)),
    })),
  };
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
