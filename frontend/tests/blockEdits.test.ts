import { describe, expect, it } from "vitest";
import { chapterVoiceEngine, chapterVoiceOf, setChapterVoice } from "../src/lib/blockEdits";
import type { Block, Chapter, SpeechProject } from "../src/lib/speech";

const block = (id: string, speaker: string, text: string, engine?: string): Block => ({
  id, speaker, voice: null, text, direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null,
  error: null, note: "", marker: "", start: null, end: null, engine: engine ?? null,
});

const project = (engine: string, one_voice = false, cast_engines: Record<string, string> = {}): SpeechProject => ({
  settings: { engine, one_voice, voice: null }, cast: {}, cast_engines,
} as unknown as SpeechProject);

const chapter = (blocks: Block[]): Chapter => ({ id: "c", title: "", blocks });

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

describe("offering a voice for a whole chapter", () => {
  it("offers it when every block of the chapter speaks with one engine", () => {
    expect(chapterVoiceEngine(project("higgs"), chapter([block("a", "Анна", "Раз"), block("b", "Пётр", "Два")]))).toBe("higgs");
  });

  it("follows a speaker's engine, and a block's own engine over it", () => {
    const cast = project("higgs", false, { Анна: "supertonic" });
    expect(chapterVoiceEngine(cast, chapter([block("a", "Анна", "Раз"), block("b", "Анна", "Два")]))).toBe("supertonic");
    expect(chapterVoiceEngine(cast, chapter([block("a", "Анна", "Раз", "higgs"), block("b", "Анна", "Два")])))
      .toBeNull();
  });

  it("does not offer it for a chapter of mixed engines", () => {
    const mixed = chapter([block("a", "Анна", "Раз", "higgs"), block("b", "Анна", "Два", "supertonic")]);
    expect(chapterVoiceEngine(project("higgs"), mixed)).toBeNull();
  });

  it("does not offer it for a cloud-rendered chapter: the provider's voice comes from the project settings", () => {
    for (const engine of ["openrouter", "google", "fal", "runware"]) {
      expect(chapterVoiceEngine(project(engine), chapter([block("a", "Анна", "Раз")])), engine).toBeNull();
    }
  });

  it("does not offer it for a chapter with no blocks", () => {
    expect(chapterVoiceEngine(project("higgs"), chapter([]))).toBeNull();
  });
});
