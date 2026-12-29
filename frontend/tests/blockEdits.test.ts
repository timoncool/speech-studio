import { afterAll, describe, expect, it, vi } from "vitest";
import { chapterVoiceEngine, chapterVoiceOf, cloneProject, duplicateBlocks, emptyBlock, insertBlock, removeBlocks, setChapterVoice } from "../src/lib/blockEdits";
import type { Block, SpeechProject } from "../src/lib/speech";

// These are pure edits. Do not initialize the UI language service (it sends a PUT).
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
const network = vi.hoisted(() => {
  const fail = vi.fn(() => { throw new Error("Unexpected request during block editing"); });
  vi.stubGlobal("fetch", fail);
  return fail;
});
afterAll(() => {
  vi.unstubAllGlobals();
  expect(network).not.toHaveBeenCalled();
});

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
    const p = project([emptyBlock("a", "РђРЅРЅР°", "Р Р°Р·")]);
    p.chapters[0].blocks[0].takes.push({ n: 1 } as never);
    const copy = cloneProject(p);
    copy.chapters[0].blocks[0].text = "Р”РІР°";
    copy.chapters[0].blocks[0].takes.push({ n: 2 } as never);
    expect(p.chapters[0].blocks[0].text).toBe("Р Р°Р·");
    expect(p.chapters[0].blocks[0].takes.length).toBe(1);
    expect(copy.chapters).not.toBe(p.chapters);
    expect(copy.chapters[0]).not.toBe(p.chapters[0]);
    expect(copy.chapters[0].blocks[0]).not.toBe(p.chapters[0].blocks[0]);
  });

  it("copies the nested containers a settings or track edit changes in place", () => {
    // The merge base is the last saved answer: an edit that changes these in place must not reach it.
    const p = project([emptyBlock("a", "РђРЅРЅР°", "Р Р°Р·")]);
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

  it("keeps managed take metadata isolated from the saved project", () => {
    const p = project([emptyBlock("a", "Anna")]);
    p._managed_takes = [{ block_id: "a", take: 1, plan_id: "plan", recipe_hash: "hash", managed: true }];
    const copy = cloneProject(p);
    copy._managed_takes![0].managed = false;
    expect(p._managed_takes[0].managed).toBe(true);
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

describe("editing the voice of a chapter", () => {
  it("sets a voice on a whole chapter, and back to the cast's", () => {
    const chapter = { id: "c", title: "", blocks: [emptyBlock("a", "Анна", "Раз"), emptyBlock("b", "Анна", "Два")] };
    expect(chapterVoiceOf(chapter)).toBeNull();
    expect(setChapterVoice(chapter, "Пётр")).toBe(2);
    expect(chapter.blocks.map((b) => b.voice)).toEqual(["Пётр", "Пётр"]);
    expect(chapterVoiceOf(chapter)).toBe("Пётр");
    chapter.blocks[1].voice = "Анна";
    expect(chapterVoiceOf(chapter)).toBeNull();
    expect(setChapterVoice(chapter, null)).toBe(2);
    expect(chapter.blocks.map((b) => b.voice)).toEqual([null, null]);
  });

  it("is offered only when every block of the chapter speaks with one local engine", () => {
    const p = project([]);
    const chapter = { id: "c", title: "", blocks: [emptyBlock("a", "Анна", "Раз"), emptyBlock("b", "Пётр", "Два")] };
    expect(chapterVoiceEngine(p, chapter)).toBe("higgs");
    chapter.blocks[0].engine = "supertonic";
    expect(chapterVoiceEngine(p, chapter)).toBeNull();
    chapter.blocks[1].engine = "supertonic";
    expect(chapterVoiceEngine(p, chapter)).toBe("supertonic");
  });

  it("follows a speaker's engine and is not offered for a cloud-rendered or empty chapter", () => {
    const p = project([]);
    p.cast_engines = { Анна: "supertonic" };
    const chapter = { id: "c", title: "", blocks: [emptyBlock("a", "Анна", "Раз"), emptyBlock("b", "Анна", "Два")] };
    expect(chapterVoiceEngine(p, chapter)).toBe("supertonic");
    chapter.blocks[0].engine = "higgs";
    expect(chapterVoiceEngine(p, chapter)).toBeNull();
    for (const engine of ["openrouter", "google", "fal", "runware"]) {
      p.settings.engine = engine;
      p.cast_engines = {};
      chapter.blocks[0].engine = undefined;
      expect(chapterVoiceEngine(p, chapter), engine).toBeNull();
    }
    expect(chapterVoiceEngine(p, { id: "empty", title: "", blocks: [] })).toBeNull();
  });
});
