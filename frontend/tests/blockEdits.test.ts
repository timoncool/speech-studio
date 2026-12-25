import { describe, expect, it } from "vitest";
import { chapterVoiceEngine, chapterVoiceOf, cloneProject, duplicateBlocks, emptyBlock, insertBlock, MIXED_CHAPTER_VOICE, removeBlocks, setChapterVoice } from "../src/lib/blockEdits";
import type { Block, SpeechProject } from "../src/lib/speech";

const project = (blocks: Block[]): SpeechProject => ({
  kind: "speech", version: 1, name: "Book", created: 0,
  settings: { lang: "ru", engine: "higgs", params: {} as never, voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video", qc: {} as never, auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25, lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true, cloud_model: "", cloud_voice: "", cloud_values: {} } as never,
  cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [],
});

const ids = (p: SpeechProject) => p.chapters.flatMap((c) => c.blocks.map((b) => b.id));

describe("editing the blocks of a project", () => {
  it("adds an empty block above or below, speaking with the neighbour", () => {
    const p = project([emptyBlock("a", "Анна", "Раз"), emptyBlock("b", "Пётр", "Два")]);
    insertBlock(p, "a", "above", "x");
    insertBlock(p, "b", "below", "y");
    expect(ids(p)).toEqual(["x", "a", "b", "y"]);
    expect(p.chapters[0].blocks[0].speaker).toBe("Анна");
    expect(p.chapters[0].blocks[3].speaker).toBe("Пётр");
    expect(insertBlock(p, "missing", "below", "z")).toBeNull();
  });

  it("copies a book for an edit without copying untouched parts by identity", () => {
    const p = project([{ ...emptyBlock("a", "Анна", "Раз"), approved_take: 4 }]);
    p.chapters[0].blocks[0].takes.push({ n: 1 } as never);
    const copy = cloneProject(p);
    copy.chapters[0].blocks[0].text = "Два";
    copy.chapters[0].blocks[0].takes.push({ n: 2 } as never);
    expect(p.chapters[0].blocks[0].text).toBe("Раз");
    expect(p.chapters[0].blocks[0].takes.length).toBe(1);
    expect(copy.chapters).not.toBe(p.chapters);
    expect(copy.chapters[0]).not.toBe(p.chapters[0]);
    expect(copy.chapters[0].blocks[0]).not.toBe(p.chapters[0].blocks[0]);
  });

  it("copies the nested containers a settings or track edit changes in place", () => {
    // The merge base is the last saved answer: an edit that changes these in place must not reach it.
    const p = project([emptyBlock("a", "Анна", "Раз")]);
    p.settings.params.temperature = 0.5;
    p.settings.qc.takes = 3;
    p.tracks = [{ id: "t", name: "Music", gain_db: 0, muted: false, clips: [{ id: "x", file: "a.mp3", label: "a", start: 0, duration: 4, cut: null }] }];
    const copy = cloneProject(p);
    copy.settings.params.temperature = 0.7;
    copy.settings.qc.takes = 5;
    copy.tracks![0].clips[0].start = 2;
    expect(p.settings.params.temperature).toBe(0.5);
    expect(p.settings.qc.takes).toBe(3);
    expect(p.tracks[0].clips[0].start).toBe(0);
    expect(copy.settings.params).not.toBe(p.settings.params);
    expect(copy.settings.qc).not.toBe(p.settings.qc);
    expect(copy.tracks![0].clips[0]).not.toBe(p.tracks[0].clips[0]);
  });

  it("keeps a director approval with the copied block", () => {
    const p = project([{ ...emptyBlock("a", "Анна", "Раз"), approved_take: 4 }]);
    const copy = cloneProject(p);
    expect(copy.chapters[0].blocks[0].approved_take).toBe(4);
  });

  it("sets a voice on a whole chapter, and back to the cast's", () => {
    const p = project([emptyBlock("a", "Анна", "Раз"), emptyBlock("b", "Анна", "Два")]);
    const chapter = p.chapters[0];
    expect(chapterVoiceOf(chapter)).toBeNull();
    expect(setChapterVoice(chapter, "Пётр")).toBe(2);
    expect(chapter.blocks.map((b) => b.voice)).toEqual(["Пётр", "Пётр"]);
    expect(chapterVoiceOf(chapter)).toBe("Пётр");
    chapter.blocks[1].voice = "Анна";
    expect(chapterVoiceOf(chapter)).toBe(MIXED_CHAPTER_VOICE);
    expect(setChapterVoice(chapter, null)).toBe(2);
    expect(chapter.blocks.map((b) => b.voice)).toEqual([null, null]);
  });

  it("clears approval when a chapter voice changes, but preserves it for unchanged blocks", () => {
    const p = project([
      { ...emptyBlock("a", "Speaker", "One"), voice: "New voice", review: "approved", approved_take: 1 },
      { ...emptyBlock("b", "Speaker", "Two"), voice: "Old voice", review: "approved", approved_take: 2 },
    ]);

    expect(setChapterVoice(p.chapters[0], "New voice")).toBe(1);
    expect([p.chapters[0].blocks[0].review, p.chapters[0].blocks[0].approved_take]).toEqual(["approved", 1]);
    expect([p.chapters[0].blocks[1].review, p.chapters[0].blocks[1].approved_take]).toEqual([undefined, undefined]);
  });

  it("keeps pinned takes and their voice when setting a chapter voice", () => {
    const p = project([
      { ...emptyBlock("pinned", "Speaker", "One"), voice: "Old voice", pinned: 3, active: 3, review: "approved", approved_take: 3 },
      { ...emptyBlock("free", "Speaker", "Two"), voice: "Old voice" },
    ]);

    expect(setChapterVoice(p.chapters[0], "New voice")).toBe(1);
    expect([p.chapters[0].blocks[0].voice, p.chapters[0].blocks[0].pinned, p.chapters[0].blocks[0].review]).toEqual(["Old voice", 3, "approved"]);
    expect(p.chapters[0].blocks[1].voice).toBe("New voice");
  });

  it("duplicates a block after its original without its takes, review or predecessor link", () => {
    const src = { ...emptyBlock("a", "Анна", "Раз"), voice: "Анна", takes: [{ n: 1 } as never], active: 1, approved_take: 1, review: "approved" as const, match_previous: true };
    const p = project([src, emptyBlock("b", "Анна", "Два")]);
    const made = duplicateBlocks(p, ["a"], () => "copy");
    expect(made).toEqual(["copy"]);
    expect(ids(p)).toEqual(["a", "copy", "b"]);
    const copy = p.chapters[0].blocks[1];
    expect([copy.text, copy.voice, copy.takes, copy.active, copy.pinned, copy.review]).toEqual(["Раз", "Анна", [], null, null, undefined]);
    expect(copy.approved_take).toBeUndefined();
    expect(copy.match_previous).toBe(false);
    expect(p.chapters[0].blocks[0].match_previous).toBe(true);
  });

  it("duplicates a block after its original without its takes or review", () => {
    const src = { ...emptyBlock("a", "Анна", "Раз"), voice: "Анна", takes: [{ n: 1 } as never], active: 1, review: "approved" as const };
    const p = project([src, emptyBlock("b", "Анна", "Два")]);
    const made = duplicateBlocks(p, ["a"], () => "copy");
    expect(made).toEqual(["copy"]);
    expect(ids(p)).toEqual(["a", "copy", "b"]);
    const copy = p.chapters[0].blocks[1];
    expect([copy.text, copy.voice, copy.takes, copy.active, copy.pinned, copy.review]).toEqual(["Раз", "Анна", [], null, null, undefined]);
  });

  it("duplicates the blocks of a selection and removes exactly the removed ones", () => {
    const p = project([emptyBlock("a", "Анна", "Раз"), emptyBlock("b", "Анна", "Два"), emptyBlock("c", "Анна", "Три")]);
    duplicateBlocks(p, ["a", "c"], (() => { let n = 0; return () => `n${++n}`; })());
    expect(ids(p)).toEqual(["a", "n1", "b", "c", "n2"]);
    expect(removeBlocks(p, ["b", "n2"])).toBe(2);
    expect(ids(p)).toEqual(["a", "n1", "c"]);
  });
});

const block = (id: string, speaker: string, text: string, engine?: string) => ({ ...emptyBlock(id, speaker, text), engine });
const chapter = (blocks: Block[]) => project(blocks).chapters[0];
const engineProject = (engine: string, cast_engines: Record<string, string> = {}) => {
  const p = project([]);
  p.settings.engine = engine;
  p.cast_engines = cast_engines;
  return p;
};
describe("offering a voice for a whole chapter", () => {
  it("offers it when every block of the chapter speaks with one engine", () => {
    expect(chapterVoiceEngine(engineProject("higgs"), chapter([block("a", "Анна", "Раз"), block("b", "Пётр", "Два")]))).toBe("higgs");
  });

  it("follows a speaker's engine, and a block's own engine over it", () => {
    const cast = engineProject("higgs", { Анна: "supertonic" });
    expect(chapterVoiceEngine(cast, chapter([block("a", "Анна", "Раз"), block("b", "Анна", "Два")]))).toBe("supertonic");
    expect(chapterVoiceEngine(cast, chapter([block("a", "Анна", "Раз", "higgs"), block("b", "Анна", "Два")])))
      .toBeNull();
  });

  it("does not offer it for a chapter of mixed engines", () => {
    const mixed = chapter([block("a", "Анна", "Раз", "higgs"), block("b", "Анна", "Два", "supertonic")]);
    expect(chapterVoiceEngine(engineProject("higgs"), mixed)).toBeNull();
  });

  it("does not offer it for a cloud-rendered chapter: the provider's voice comes from the project settings", () => {
    for (const engine of ["openrouter", "google", "fal", "runware"]) {
      expect(chapterVoiceEngine(engineProject(engine), chapter([block("a", "Анна", "Раз")])), engine).toBeNull();
    }
  });

  it("does not offer it for a chapter with no blocks", () => {
    expect(chapterVoiceEngine(engineProject("higgs"), chapter([]))).toBeNull();
  });
});
