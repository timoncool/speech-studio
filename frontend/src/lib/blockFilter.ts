import type { Block, BlockState } from "./speech";

/** Which blocks a long project shows: all of them, the ones that still need work, or one state. */
export type StatusFilter = "all" | "problem" | "pending" | "stale" | "failed" | "ready";

export const STATUS_FILTERS: readonly StatusFilter[] = ["all", "problem", "pending", "stale", "failed", "ready"];

/** What a reader of a finished book looks for first: the blocks that are not voiced yet, are out of date or failed. */
export function matchesStatus(state: BlockState, filter: StatusFilter): boolean {
  if (filter === "all") return true;
  if (filter === "problem") return state === "pending" || state === "stale" || state === "failed";
  return state === filter;
}

export type ReviewFilter = "all" | "none" | "approved" | "fix";

export function matchesReview(review: Block["review"], filter: ReviewFilter): boolean {
  return filter === "all" || (filter === "none" ? !review : review === filter);
}

/** A block passes when its state, its review and the search all match; the search reads the text and the speaker. */
export function blockPasses(block: Block, state: BlockState, status: StatusFilter, review: ReviewFilter, query: string): boolean {
  if (!matchesStatus(state, status) || !matchesReview(block.review, review)) return false;
  const wanted = query.trim().toLowerCase();
  if (!wanted) return true;
  return block.text.toLowerCase().includes(wanted) || block.speaker.toLowerCase().includes(wanted);
}

/** The blocks a filter shows, in the project's order: a project of thousands keeps one walk over its blocks. `keep`
 * holds rows the reader is working in: a status the save brought in must not unmount the row being typed in. */
export function visibleBlocks(blocks: Block[], stateOf: (b: Block) => BlockState, status: StatusFilter, review: ReviewFilter, query: string, keep?: ReadonlySet<string>): Block[] {
  return blocks.filter((b) => keep?.has(b.id) || blockPasses(b, stateOf(b), status, review, query));
}
