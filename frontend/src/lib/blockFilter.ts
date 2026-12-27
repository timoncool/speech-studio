import { currentPlaybackTake } from "./continuousPlayback";
import type { Block, BlockState, EngineCaps, SpeechProject, Take } from "./speech";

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

/** The four book stages, from preparation to the finished file. */
export type BookStage = "preparation" | "voicing" | "review" | "export";

/** The facts a stage can show: preparation, voicing and review stay distinct. */
export type BookStageFact =
  | "raw" | "prepared" | "unchecked"
  | "unvoiced" | "voiced" | "missing"
  | "awaiting" | "confirmed" | "fix"
  | "stale" | "failed" | "hidden" | "skipped";

export const BOOK_STAGES: readonly BookStage[] = ["preparation", "voicing", "review", "export"];

/** The facts shown for each stage; hidden and skipped blocks are shown beside any stage. */
export const STAGE_FACTS: Readonly<Record<BookStage, readonly BookStageFact[]>> = {
  preparation: ["raw", "prepared", "unchecked"],
  voicing: ["unvoiced", "voiced", "missing", "stale", "failed"],
  review: ["awaiting", "confirmed", "fix", "stale", "failed"],
  export: ["voiced", "unvoiced", "confirmed", "missing", "fix", "stale", "failed"],
};

export const DEFAULT_STAGE_FACT: Readonly<Record<BookStage, BookStageFact>> = {
  preparation: "raw",
  voicing: "unvoiced",
  review: "awaiting",
  export: "voiced",
};

/** Where a fact lives when it is opened from beside the stage itself. */
export const FACT_STAGE: Readonly<Record<BookStageFact, BookStage>> = {
  raw: "preparation", prepared: "preparation", unchecked: "preparation",
  unvoiced: "voicing", voiced: "voicing", missing: "voicing",
  awaiting: "review", confirmed: "review", fix: "review",
  stale: "voicing", failed: "voicing", hidden: "voicing", skipped: "voicing",
};

export type BookStageSummary = {
  /** Blocks that are neither hidden nor skipped. */
  active: number;
  ids: Readonly<Record<BookStageFact, readonly string[]>>;
};

function emptyStageIds(): Record<BookStageFact, string[]> {
  return {
    raw: [], prepared: [], unchecked: [],
    unvoiced: [], voiced: [], missing: [],
    awaiting: [], confirmed: [], fix: [],
    stale: [], failed: [], hidden: [], skipped: [],
  };
}

// Keep this module free of runtime imports from speech: speech pulls the API client and its startup language request.
function engineFor(project: SpeechProject, block: Block): string {
  return project.settings.one_voice
    ? project.settings.engine
    : block.engine || project.cast_engines?.[block.speaker] || project.settings.engine;
}

function voiceFor(project: SpeechProject, block: Block): string | null {
  return project.settings.one_voice ? project.settings.voice || null
    : block.voice || (block.lang && block.lang !== project.settings.lang ? project.settings.lang_voices?.[block.lang] : null)
      || project.cast[block.speaker] || project.settings.voice || null;
}

function reviewableFor(block: Block): Take | null {
  if (block.pinned != null && block.pinned !== block.active) return null;
  let found: Take | null = null;
  for (const take of block.takes) {
    if (take.n !== block.active) continue;
    if (found) return null;
    found = take;
  }
  return found?.file?.trim() ? found : null;
}

function sameRecording(a: Take | null | undefined, b: Take | null | undefined): boolean {
  return !!a && !!b && a.n === b.n && !!a.file?.trim() && a.file === b.file
    && a.key === b.key && a.created === b.created;
}

function confirmedCurrent(block: Block, current: NonNullable<ReturnType<typeof currentPlaybackTake>>): boolean {
  if (block.review !== "approved" || block.approved_take_inferred) return false;
  const reviewable = reviewableFor(block);
  return !!reviewable && sameRecording(reviewable, current)
    && (block.approved_take == null || block.approved_take === current.n);
}

/**
 * One walk over a book derives the stage facts from the authority the editor already has: the calculated block state,
 * the current take predicate, the current role/cast voice and the explicit review. It never asks the server to prepare
 * blocks and keeps stale, failed, hidden and skipped blocks out of the active pipeline.
 */
export function summarizeBookStages(
  project: SpeechProject | null | undefined,
  engines: readonly EngineCaps[] | null | undefined,
): BookStageSummary {
  const ids = emptyStageIds();
  let active = 0;
  if (!project) return { active, ids };
  const engineById = new Map((engines ?? []).map((engine) => [engine.id, engine] as const));
  for (const chapter of project.chapters) {
    for (const block of chapter.blocks) {
      const status = project.status?.[block.id];
      const state = status?.state ?? "pending";
      if (block.hidden) {
        ids.hidden.push(block.id);
        continue;
      }
      if (state === "skipped") {
        ids.skipped.push(block.id);
        continue;
      }
      active++;
      if (block.review === "fix") ids.fix.push(block.id);
      const current = currentPlaybackTake(project, block);
      if (current) {
        ids.voiced.push(block.id);
        if (block.review !== "fix") {
          if (confirmedCurrent(block, current)) ids.confirmed.push(block.id);
          else ids.awaiting.push(block.id);
        }
      }
      if (state === "stale") {
        ids.stale.push(block.id);
        continue;
      }
      if (state === "failed") {
        ids.failed.push(block.id);
        continue;
      }
      if (current) continue;
      if (state === "ready") {
        ids.missing.push(block.id);
        continue;
      }
      if (state !== "pending") continue;
      ids.unvoiced.push(block.id);
      const caps = engineById.get(engineFor(project, block));
      const voiced = voiceFor(project, block) !== null || caps?.needs_voice === false;
      if (!block.text.trim() || !voiced) ids.raw.push(block.id);
      else if (status) ids.prepared.push(block.id);
      else ids.unchecked.push(block.id);
    }
  }
  return { active, ids };
}
