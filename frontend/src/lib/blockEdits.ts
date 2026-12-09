import type { Chapter } from "./speech";

/** The voice every block of a chapter speaks with, or null when they differ (or inherit from the cast): what the chapter
 * picker shows. */
export function chapterVoiceOf(chapter: Chapter): string | null {
  const first = chapter.blocks[0]?.voice ?? null;
  return chapter.blocks.every((b) => (b.voice ?? null) === first) ? first : null;
}

/** Sets the voice of every block of a chapter at once (null — back to the cast's voice): a whole chapter of the book
 * spoken by another narrator, without a block-by-block edit. */
export function setChapterVoice(chapter: Chapter, voice: string | null): number {
  let changed = 0;
  for (const block of chapter.blocks) {
    if ((block.voice ?? null) !== voice) changed++;
    block.voice = voice;
  }
  return changed;
}
