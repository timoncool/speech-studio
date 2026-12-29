import { afterAll, describe, expect, it, vi } from "vitest";
import { chapterVoiceEngine, chapterVoiceOf, cloneProject, duplicateBlocks, emptyBlock, insertBlock, removeBlocks, setChapterVoice } from "../src/lib/blockEdits";
import { visibleBlocks } from "../src/lib/blockFilter";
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

  it("drops linked target readiness when direction, speed or effective seed changes", () => {
    const target = emptyBlock("b", "Anna", "Two");
    target.match_previous = { source: "a", target: "b", baseline_wpm: null };
    const saved = project([emptyBlock("a", "Anna", "One"), target]);
    target.params = { ...saved.settings.params, speed: 1, seed: 10 };
    saved.status = { b: { state: "ready", key: "linked" } };
    for (const change of [{ direction: "Quiet" }, { params: { ...target.params, speed: 1.1 } }, { seed_override: 0 }]) {
      const draft = cloneProject(saved);
      Object.assign(draft.chapters[0].blocks[1], change);
      expect(draft.status?.b.state).toBe("stale");
      expect(visibleBlocks(draft.chapters[0].blocks, block => draft.status?.[block.id]?.state ?? "pending",
        "ready", "all", "", new Set())).toEqual([]);
    }
  });

  it("tracks effective source speed and seed, ignoring displaced overrides", () => {
    const source = emptyBlock("a", "Anna", "One");
    const target = emptyBlock("b", "Anna", "Two");
    target.match_previous = { source: "a", target: "b", baseline_wpm: null };
    const saved = project([source, target]);
    saved.status = { b: { state: "ready", key: "linked" } };
    saved.settings.params = { ...saved.settings.params, speed: 1, seed: 10 };
    saved.cast_params = { Anna: { ...saved.settings.params, seed: 20 } };
    source.params = { ...saved.settings.params, seed: 30 };
    source.seed_override = 40;
    saved.settings.one_voice = true;
    const single = cloneProject(saved);
    single.chapters[0].blocks[0].seed_override = 41;
    expect(single.status?.b.state).toBe("ready");
    single.settings.params.speed = 1.1;
    expect(single.status?.b.state).toBe("stale");

    saved.settings.one_voice = false;
    const draft = cloneProject(saved);
    const previous = draft.chapters[0].blocks[0];
    previous.seed_override = 0;
    expect(draft.status?.b.state).toBe("stale");
    previous.seed_override = null;
    draft.settings.params.seed = 40;
    expect(draft.status?.b.state).toBe("ready");
    delete previous.seed_override;
    expect(draft.status?.b.state).toBe("stale");
    previous.params = null;
    draft.cast_params!.Anna.seed = 40;
    expect(draft.status?.b.state).toBe("stale");
    draft.chapters[0].blocks[1].params = { ...saved.cast_params.Anna };
    expect(draft.status?.b.state).toBe("ready");
  });

  it("invalidates only links whose inputs changed across pending edits", () => {
    const source = emptyBlock("a", "Anna", "One");
    source.active = 1;
    source.takes = [{ n: 1 }, { n: 2 }] as never;
    const target = emptyBlock("b", "Anna", "Two");
    target.match_previous = { target: "b", source: "a", baseline_wpm: null };
    const saved = project([source, target, emptyBlock("c", "Anna")]);
    saved.status = { b: { state: "ready", key: "linked" } };
    const edit = cloneProject(saved);
    edit.chapters[0].blocks[2].text = "Unrelated";
    const next = cloneProject(edit);
    const chapter = next.chapters[0];
    const state = (block: Block) => next.status?.[block.id]?.state ?? "pending";
    const visible = (filter: "ready" | "problem") =>
      visibleBlocks(chapter.blocks, state, filter, "all", "", new Set()).map(block => block.id);
    expect(visible("ready")).toEqual(["b"]);
    expect(visible("problem")).not.toContain("b");
    chapter.blocks[0].active = 2;
    expect(state(target)).toBe("stale");
    expect(visible("ready")).toEqual([]);
    expect(visible("problem")).toContain("b");
    expect(chapter.blocks.filter(block => state(block) === "stale")).toHaveLength(1);
    chapter.blocks[0].active = 1;
    expect(state(target)).toBe("ready");
    chapter.blocks[0].speaker = "Bob";
    expect(state(target)).toBe("stale");
    chapter.blocks[0].speaker = "Anna";
    chapter.blocks.reverse();
    expect(state(target)).toBe("stale");
    chapter.blocks.reverse();
    chapter.blocks.shift();
    expect(state(target)).toBe("stale");
    expect(saved.status.b.state).toBe("ready");
  });

  it("duplicates a linked line with its original reference but no link or trial", () => {
    const original: Block = {
      ...emptyBlock("b", "Anna"), own_ref: { file: "original.wav", text: "Hi", whole: false },
      match_previous: { target: "b", source: "a", baseline_wpm: 120 },
      takes: [{ n: 1, alignment_trial: { link: null, inputs: "token", audio: "hash" } } as never],
    };
    const before = structuredClone(original);
    const book = project([emptyBlock("a", "Anna"), original]);
    duplicateBlocks(book, ["b"], () => "copy");
    const copy = book.chapters[0].blocks[2];
    expect(copy.match_previous).toBeUndefined();
    expect(copy.takes).toEqual([]);
    expect(copy.own_ref).toEqual(original.own_ref);
    expect(copy.own_ref).not.toBe(original.own_ref);
    expect(original).toEqual(before);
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
