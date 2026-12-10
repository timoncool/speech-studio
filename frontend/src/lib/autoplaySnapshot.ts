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
  const status = snapshot.status ? { ...snapshot.status } : undefined;
  for (const id of ids) {
    // The run's eligibility comes from the status the live copy has for the block, not from the snapshot's: a block the
    // window hid or re-voiced is no longer the ready block the run read.
    if (!status) break;
    const mine = liveBlock(live, id);
    const entry = live.status?.[id];
    // The studio's own rule (speech::project::status): a hidden block is skipped whatever its take. The window's copy does
    // not carry that state until a save answers, so the reconciled model derives it here — the scale and seeks follow.
    if (mine?.hidden) status[id] = { state: "skipped", key: entry?.key ?? "" };
    else if (entry) status[id] = entry;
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
        const mine = liveBlock(live, block.id);
        return mine ? [mine] : [];
      }),
    })),
  };
}

/** The block fields whose change can change what the run sounds or whether the block is still eligible for it: an edit or
 * a history step is the run's local data change only when one of these differs, while a note or a marker does not. */
const RUN_FIELDS = [
  "active", "pinned", "hidden", "pause_ms", "voice", "fx", "mix", "takes", "cut_previous", "start", "end",
  "lang", "speaker", "engine", "params", "direction", "own_ref", "review", "text",
] as const;

/** The takes a local edit can reshape: a trim moves the kept edges, a take choice or a new take changes the list. */
function sameTakes(before: Block["takes"], after: Block["takes"]): boolean {
  if (before.length !== after.length) return false;
  for (let i = 0; i < before.length; i++) {
    const x = before[i];
    const y = after[i];
    const cut = (t: { cut?: [number, number] | null }) => (t.cut ? `${t.cut[0]},${t.cut[1]}` : "");
    if (x.n !== y.n || x.file !== y.file || cut(x) !== cut(y)) return false;
  }
  return true;
}

/** Whether two copies of a block sound and qualify the same way: the check walks the run's fields, and the book's blocks
 * that the edit did not touch usually differ in no scalar at all. */
function sameRunData(before: Block, after: Block): boolean {
  for (const field of RUN_FIELDS) {
    if (field === "takes") {
      if (!sameTakes(before.takes, after.takes)) return false;
    } else if (field === "mix" || field === "params" || field === "own_ref") {
      if (JSON.stringify(before[field] ?? null) !== JSON.stringify(after[field] ?? null)) return false;
    } else if ((before[field] ?? null) !== (after[field] ?? null)) return false;
  }
  return true;
}

/** The blocks whose run-relevant data differs between two copies of the project: a local edit, or Undo/Redo, made them —
 * never a job reload, which does not pass through the local edit path. A block that appeared or disappeared meanwhile has
 * no take the snapshot could sound from it. */
export function changedBlocks(before: SpeechProject, after: SpeechProject): ReadonlySet<string> {
  const afterById = new Map<string, Block>();
  for (const chapter of after.chapters) for (const block of chapter.blocks) afterById.set(block.id, block);
  const ids = new Set<string>();
  for (const chapter of before.chapters) {
    for (const block of chapter.blocks) {
      const mine = afterById.get(block.id);
      if (mine && !sameRunData(block, mine)) ids.add(block.id);
    }
  }
  return ids;
}

/** The blocks whose local playback edit is numbered after `since`: the reader's edits made since a voicing run began.
 * A take the run writes reaches the window through the job's own reloads and is never numbered, so it cannot be mistaken
 * for one of these. */
export function editsAfter(edits: ReadonlyMap<string, number>, since: number): ReadonlySet<string> {
  const ids = new Set<string>();
  for (const [id, at] of edits) if (at > since) ids.add(id);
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
