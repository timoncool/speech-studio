import { isCloudEngine } from "./engines";
import { engineOf, type Chapter, type SpeechProject } from "./speech";

/** The voice every block of a chapter speaks with, or null when they differ (or inherit from the cast): what the chapter
 * picker shows. */
export function chapterVoiceOf(chapter: Chapter): string | null {
  const first = chapter.blocks[0]?.voice ?? null;
  return chapter.blocks.every((b) => (b.voice ?? null) === first) ? first : null;
}

/** The engine a whole-chapter voice would apply to, or null when no single voice fits the chapter: its blocks do not all
 * speak with one engine, or that engine takes the narrator's voice from the project's settings rather than the block
 * (a cloud provider), so setting a block voice would change nothing while making the chapter's takes stale. */
export function chapterVoiceEngine(project: SpeechProject, chapter: Chapter): string | null {
  const first = chapter.blocks[0];
  if (!first) return null;
  const engine = engineOf(project, first);
  if (isCloudEngine(engine)) return null;
  return chapter.blocks.every((block) => engineOf(project, block) === engine) ? engine : null;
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
