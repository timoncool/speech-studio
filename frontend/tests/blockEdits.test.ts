import { describe, expect, it } from "vitest";
import { chapterVoiceOf, setChapterVoice } from "../src/lib/blockEdits";
import type { Block, Chapter } from "../src/lib/speech";

const block = (id: string, speaker: string, text: string): Block => ({
  id, speaker, voice: null, text, direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null,
  error: null, note: "", marker: "", start: null, end: null,
});

describe("editing the voice of a chapter", () => {
  it("sets a voice on a whole chapter, and back to the cast's", () => {
    const chapter: Chapter = { id: "c", title: "", blocks: [block("a", "Анна", "Раз"), block("b", "Анна", "Два")] };
    expect(chapterVoiceOf(chapter)).toBeNull();
    expect(setChapterVoice(chapter, "Пётр")).toBe(2);
    expect(chapter.blocks.map((b) => b.voice)).toEqual(["Пётр", "Пётр"]);
    expect(chapterVoiceOf(chapter)).toBe("Пётр");
    chapter.blocks[1].voice = "Анна";
    expect(chapterVoiceOf(chapter)).toBeNull();
    expect(setChapterVoice(chapter, null)).toBe(2);
    expect(chapter.blocks.map((b) => b.voice)).toEqual([null, null]);
  });
});
