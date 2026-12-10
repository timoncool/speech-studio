import { describe, expect, it } from "vitest";
import { cloneProject, duplicateBlocks, emptyBlock, insertBlock, removeBlocks } from "../src/lib/blockEdits";
import type { Block, QcSettings, SpeechParams, SpeechProject, SpeechSettings } from "../src/lib/speech";

const params = (): SpeechParams => ({ temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "random", seed: 42, max_tokens: 0, steps: 8, speed: 1 });
const qc = (): QcSettings => ({ asr_check: false, strictness: "normal", takes: 1, similarity: false, heuristics: ["defect"] });
const settings = (): SpeechSettings => ({
  lang: "ru", engine: "higgs", params: params(), voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
  qc: qc(), auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25,
  lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true,
  autoplay: false, cloud_model: "", cloud_voice: "", cloud_values: {}, lang_voices: {}, one_voice: false,
});

const project = (blocks: Block[]): SpeechProject => ({
  kind: "speech", version: 1, name: "Book", created: 0,
  settings: settings(),
  cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [],
});

const ids = (p: SpeechProject) => p.chapters.flatMap((c) => c.blocks.map((b) => b.id));

describe("editing the blocks of a project", () => {
  it("adds an empty block above or below, speaking with the neighbour", () => {
    const p = project([emptyBlock("a", "РђРЅРЅР°", "Р Р°Р·"), emptyBlock("b", "РџС‘С‚СЂ", "Р”РІР°")]);
    insertBlock(p, "a", "above", "x");
    insertBlock(p, "b", "below", "y");
    expect(ids(p)).toEqual(["x", "a", "b", "y"]);
    expect(p.chapters[0].blocks[0].speaker).toBe("РђРЅРЅР°");
    expect(p.chapters[0].blocks[3].speaker).toBe("РџС‘С‚СЂ");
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

  it("duplicates a block after its original without its takes or review", () => {
    const src = { ...emptyBlock("a", "РђРЅРЅР°", "Р Р°Р·"), voice: "РђРЅРЅР°", takes: [{ n: 1 } as never], active: 1, review: "approved" as const };
    const p = project([src, emptyBlock("b", "РђРЅРЅР°", "Р”РІР°")]);
    const made = duplicateBlocks(p, ["a"], () => "copy");
    expect(made).toEqual(["copy"]);
    expect(ids(p)).toEqual(["a", "copy", "b"]);
    const copy = p.chapters[0].blocks[1];
    expect([copy.text, copy.voice, copy.takes, copy.active, copy.pinned, copy.review]).toEqual(["Р Р°Р·", "РђРЅРЅР°", [], null, null, undefined]);
  });

  it("duplicates the blocks of a selection and removes exactly the removed ones", () => {
    const p = project([emptyBlock("a", "РђРЅРЅР°", "Р Р°Р·"), emptyBlock("b", "РђРЅРЅР°", "Р”РІР°"), emptyBlock("c", "РђРЅРЅР°", "РўСЂРё")]);
    duplicateBlocks(p, ["a", "c"], (() => { let n = 0; return () => `n${++n}`; })());
    expect(ids(p)).toEqual(["a", "n1", "b", "c", "n2"]);
    expect(removeBlocks(p, ["b", "n2"])).toBe(2);
    expect(ids(p)).toEqual(["a", "n1", "c"]);
  });
});
