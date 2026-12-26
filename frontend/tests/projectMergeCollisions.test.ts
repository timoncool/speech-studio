import "./support/initialLanguage";
import { describe, expect, it } from "vitest";
import { emptyBlock } from "../src/lib/blockEdits";
import { planProjectMerge, rebaseProject } from "../src/lib/projectMerge";
import type { Block, QcCheck, SpeechProject, Take, Track, TrackClip } from "../src/lib/speech";

const chapter = (id: string, ...blocks: Block[]) => ({ id, title: id, blocks });
const block = (id: string) => emptyBlock(id, "Anna", id);
const track = (id: string, ...clips: TrackClip[]): Track => ({ id, name: id, gain_db: 0, muted: false, clips });
const clip = (id: string): TrackClip => ({ id, file: id + ".wav", label: id, start: 0, duration: 5, cut: null });
const take = (n: number, file = n + ".wav"): Take => ({
  n, file, duration: 5, seed: n, temperature: 1, key: "k" + n, created: 1, source: "synth", synth_secs: 1,
  retried: [], qc: null, cost: null, estimate: null, text: "book", direction: "", fit_stretch: 1, fit_lead: 0, fit_over: false,
});
const qc = (wer: number): QcCheck => ({
  text_checked: true, wer, words: 10, inserted: 0, deleted: 0, substituted: 0, heard: "book",
  passed: true, similarity: null, similar: null, issues: [],
});
const vote = (n: number) => ({ sides: [{ engine: "supertonic", voice: null, take: n }], picked: 0 });
const layout = (p: SpeechProject) => p.chapters.map((c) => [c.id, ...c.blocks.map((b) => b.id)]);

function freeze<T extends object>(object: T): T {
  for (const value of Object.values(object)) if (value && typeof value === "object") freeze(value);
  return Object.freeze(object);
}
const project = (...blocks: Block[]): SpeechProject => ({
  kind: "speech", version: 1, name: "Book", created: 0, cast: {}, dictionary: [],
  chapters: [chapter("a", ...blocks), chapter("b")],
  settings: {
    lang: "ru", engine: "supertonic", voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
    params: { temperature: 1, top_k: 50, top_p: 1, seed_mode: "fixed", seed: 42, max_tokens: 0, steps: 8, speed: 1 },
    qc: { asr_check: true, strictness: "normal", takes: 2, similarity: false },
    auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25,
    lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true,
    level_pieces: true, cloud_model: "", cloud_voice: "", cloud_values: {},
  },
});

describe("field ownership", () => {
  it("distinguishes undo, removal, null, zero and false from a concurrent change", () => {
    const base = project({ ...block("x"), pause_ms: 120, cut_previous: true, lang: "ru", engine: "higgs" });
    const local = structuredClone(base);
    const mine = local.chapters[0].blocks[0];
    mine.note = "edit";
    mine.note = "";
    mine.cut_previous = false;
    mine.pause_ms = 0;
    mine.engine = null;
    delete mine.lang;
    local.settings.qc.takes = 5;
    const server = structuredClone(base);
    const theirs = server.chapters[0].blocks[0];
    theirs.note = "remote";
    theirs.pause_ms = null;
    theirs.lang = "en";
    server.settings.qc.similarity = true;
    server.status = { x: { state: "ready", key: "key" } };
    const plan = planProjectMerge(freeze(base), freeze(local), freeze(server));
    expect(plan.project.chapters[0].blocks[0]).toEqual({ ...mine, note: "remote" });
    expect(plan.project.chapters[0].blocks[0]).not.toHaveProperty("lang");
    expect(plan.project.settings.qc).toMatchObject({ takes: 5, similarity: true });
    expect(plan.project.status).toEqual(server.status);
    expect(plan.conflicts).toEqual(["block.x.lang", "block.x.pause_ms"]);
  });

  it("does not materialize a dictionary in a thin project", () => {
    const thin = project(block("x"));
    Reflect.deleteProperty(thin, "dictionary");
    const plan = planProjectMerge(thin, project(block("x")), thin);
    expect(plan.project).not.toHaveProperty("dictionary");
    expect(plan.conflicts).toEqual([]);
  });

  it("does not apply incoming voices under a local engine change or discard another speaker", () => {
    const base = project(block("x"));
    const local = structuredClone(base);
    local.settings.engine = "higgs";
    const server = project({ ...block("x"), voice: "F1" }, { ...block("y"), voice: "M1" });
    server.settings.voice = "F2";
    server.cast = { Anna: "M2", Boris: "vivian" };
    server.cast_engines = { Boris: "qwen3-tts" };
    server.cast_fx = { Boris: "radio" };
    const plan = planProjectMerge(base, local, server);
    expect(plan.project.settings).toMatchObject({ engine: "higgs", voice: null });
    expect(plan.project.cast).toEqual({ Boris: "vivian" });
    expect(plan.project.cast_fx).toEqual(server.cast_fx);
    expect(plan.project.chapters[0].blocks.map((b) => b.voice)).toEqual([null, null]);
    expect(plan.conflicts).toEqual(["block.x.voice", "block.y.voice", "cast.Anna", "settings.voice"]);
  });

  it("does not restore an old preset when the opposing voice targets a different engine", () => {
    const base = project({ ...block("x"), voice: "F1" });
    base.settings.voice = "F1";
    base.cast.Anna = "F1";
    const local = structuredClone(base);
    local.settings.engine = "qwen3-tts";
    const server = project({ ...block("x"), voice: "M2" });
    server.settings.voice = "M2";
    server.cast.Anna = "M2";
    for (const plan of [planProjectMerge(base, local, server), planProjectMerge(base, server, local)]) {
      expect(plan.project.settings.voice).toBeNull();
      expect(plan.project.cast).toEqual({});
      expect(plan.project.chapters[0].blocks[0].voice).toBeNull();
      expect(plan.conflicts).toEqual(["block.x.voice", "cast.Anna", "settings.voice"]);
    }
  });

  it("uses the final one_voice engine even when neither side chose the combined engine", () => {
    const base = project({ ...block("x"), engine: "supertonic" });
    base.settings.engine = "higgs";
    base.cast_engines = { Anna: "supertonic" };
    const local = structuredClone(base);
    local.settings.engine = "qwen3-tts";
    local.cast.Anna = "F1";
    local.chapters[0].blocks[0].voice = "M2";
    const server = structuredClone(base);
    server.settings.one_voice = true;
    server.cast.Anna = "incoming";
    server.chapters[0].blocks[0].voice = "incoming";
    const plan = planProjectMerge(freeze(base), freeze(local), freeze(server));
    expect(plan.project.cast).toEqual({});
    expect(plan.project.chapters[0].blocks[0].voice).toBeNull();
    expect(plan.conflicts).toEqual(["block.x.voice", "cast.Anna"]);
  });

  it("keeps compatible language and speaker settings independent by key", () => {
    const base = project();
    base.settings.lang_voices = { es: "F1" };
    const local = structuredClone(base);
    local.settings.lang_voices = { ru: "F2" };
    local.cast_params = { Anna: { ...base.settings.params, steps: 9 } };
    const server = structuredClone(base);
    server.settings.lang_voices = { es: "F1", fr: "F3" };
    server.cast_params = { Boris: { ...base.settings.params, speed: 1.2 } };
    const plan = planProjectMerge(base, local, server);
    expect(plan.project.settings.lang_voices).toEqual({ ru: "F2", fr: "F3" });
    expect(plan.project.cast_params).toEqual({ ...server.cast_params, ...local.cast_params });
    expect(plan.conflicts).toEqual([]);
  });
});

describe("recording identity", () => {
  it("merges independent QC fields, cuts and the job's appended recording", () => {
    const base = project({ ...block("x"), takes: [{ ...take(1), qc: qc(0) }, take(2)], active: 1 });
    const local = structuredClone(base);
    const mine = local.chapters[0].blocks[0];
    mine.takes[0].qc!.similarity = 0.8;
    mine.takes[1].cut = [1, 3];
    const server = structuredClone(base);
    const theirs = server.chapters[0].blocks[0];
    theirs.takes[0].qc!.wer = 0.2;
    theirs.takes[1].qc = qc(0.5);
    theirs.takes.push(take(3));
    theirs.active = 3;
    const plan = planProjectMerge(freeze(base), freeze(local), freeze(server));
    expect(plan.project.chapters[0].blocks[0]).toEqual({
      ...theirs, takes: [{ ...take(1), qc: { ...qc(0.2), similarity: 0.8 } }, { ...take(2), qc: qc(0.5), cut: [1, 3] }, take(3)],
    });
    expect(plan.conflicts).toEqual([]);
  });

  it("reports incompatible assessments without leaking the transcript or file path", () => {
    const assessed = (wer: number) => project({ ...block("x"), takes: [{ ...take(1, "D:/private/file.wav"), qc: qc(wer) }] });
    const plan = planProjectMerge(assessed(0), assessed(0.1), assessed(0.2));
    expect(plan.conflicts).toEqual(["block.x.take.1.qc.wer"]);
    expect(plan.project.chapters[0].blocks[0].takes[0].qc?.wer).toBe(0.1);
  });

  it("never transfers a pin, approval or comparison to the other file with the same number", () => {
    const base = project(block("x"));
    const local = project({ ...block("x"), takes: [take(1, "mine.wav")] });
    const server = project({ ...block("x"), takes: [take(1, "theirs.wav")], active: 1, pinned: 1, review: "approved", ab: [vote(1)] });
    const plan = planProjectMerge(base, local, server);
    expect(plan.project.chapters[0].blocks[0]).toMatchObject({ takes: [take(1, "mine.wav")], active: null, pinned: null, review: "", ab: [] });
    expect(plan.conflicts).toContain("block.x.take.1.added");
    const reverse = rebaseProject(base, server, local);
    expect(reverse.chapters[0].blocks[0]).toEqual(server.chapters[0].blocks[0]);
  });

  it("rejects a trim on a replacement file and removes references to unknown takes", () => {
    const base = project({ ...block("x"), takes: [take(1)], active: 1 });
    const local = project({ ...block("x"), takes: [{ ...take(1), cut: [1, 2] }], active: 1, pinned: 9, ab: [vote(1), vote(8)] });
    const server = project({ ...block("x"), takes: [take(1, "other.wav")], active: 1, review: "approved" });
    const plan = planProjectMerge(base, local, server);
    expect(plan.project.chapters[0].blocks[0]).toMatchObject({
      takes: [{ ...take(1), cut: [1, 2] }], active: 1, pinned: null, ab: [vote(1)], review: "",
    });
    expect(plan.conflicts).toContain("block.x.take.1.file");
    expect(plan.conflicts).toContain("block.x.pinned");
  });

  it("marks ambiguous input explicitly and never emits duplicate ids", () => {
    const base = project();
    const server = project({ ...block("x"), takes: [take(1), take(1, "other.wav")], active: 1 });
    server.chapters.push(chapter("a"));
    server.chapters[1].blocks.push(block("x"));
    server.tracks = [track("a", clip("x")), track("a"), track("b", clip("x"))];
    const plan = planProjectMerge(base, base, server);
    expect(layout(plan.project)).toEqual([["a", "x"], ["b"]]);
    expect(plan.project.chapters[0].blocks[0].takes).toEqual([take(1)]);
    expect(plan.project.chapters[0].blocks[0].active).toBeNull();
    expect(plan.project.tracks).toEqual([track("a", clip("x")), track("b")]);
    expect(plan.conflicts).toEqual([
      "block.x.active", "invalid:block.x.duplicate", "invalid:block.x.take.1.duplicate", "invalid:chapter.a.duplicate",
      "invalid:clip.x.duplicate", "invalid:track.a.duplicate",
    ]);
  });

  it("does not carry unchanged choices across a reused take number", () => {
    const base = project({ ...block("x"), takes: [take(1)], active: 1, pinned: 1, ab: [vote(1)], review: "approved" });
    const server = structuredClone(base);
    server.chapters[0].blocks[0].takes = [take(1, "replacement.wav")];
    const plan = planProjectMerge(base, base, server);
    expect(plan.project.chapters[0].blocks[0]).toMatchObject({
      takes: [take(1, "replacement.wav")], active: null, pinned: null, ab: [], review: "",
    });
    expect(plan.conflicts).toEqual(["block.x.ab", "block.x.active", "block.x.pinned", "block.x.review"]);
  });
});

describe("project-wide identities", () => {
  it("keeps a local clip move and the remote trim on the same file", () => {
    const base = { ...project(block("x")), tracks: [track("a", clip("x")), track("b")] };
    const local = structuredClone(base);
    local.tracks[0].clips = [];
    local.tracks[1].clips = [{ ...clip("x"), start: 9 }];
    const server = structuredClone(base);
    server.tracks[0].clips[0].cut = [1, 4];
    expect(rebaseProject(base, local, server).tracks).toEqual([
      track("a"), track("b", { ...clip("x"), start: 9, cut: [1, 4] }),
    ]);
    expect(planProjectMerge(base, local, server).conflicts).toEqual([]);
  });

  it("resolves opposing moves before placing adjacent additions and preserves the job's take", () => {
    const base = project(block("x"), block("y"));
    base.chapters[1].blocks.push(block("z"));
    const local = project();
    local.chapters[1].blocks = [block("z"), { ...block("y"), note: "local" }, block("x")];
    const server = project();
    server.chapters[1].blocks = [block("z"), block("s1"), block("s2")];
    server.chapters.unshift(chapter("new", { ...block("y"), takes: [take(1)], active: 1 }, block("s3")));
    server.chapters[1].blocks = [block("x")];
    const plan = planProjectMerge(freeze(base), freeze(local), freeze(server));
    expect(layout(plan.project)).toEqual([["new", "s3"], ["a"], ["b", "z", "s1", "s2", "y", "x"]]);
    expect(plan.conflicts).toEqual(["block.y.chapter"]);
    expect(plan.project.chapters[2].blocks[3]).toMatchObject({ active: 1, note: "local", takes: [take(1)] });
    expect(rebaseProject(base, local, server)).toEqual(plan.project);
  });

  it("does not copy a removed source when the edited block follows a remote move", () => {
    const base = project(block("x"));
    const local = project({ ...block("x"), text: "edited" });
    const server = { ...project(), chapters: [chapter("intro", block("x")), chapter("b")] };
    const plan = planProjectMerge(base, local, server);
    expect(layout(plan.project)).toEqual([["intro", "x"], ["b"]]);
    expect(plan.project.chapters[0].blocks[0].text).toBe("edited");
    expect(plan.conflicts).toEqual([]);
  });

  it("keeps a move even without a field edit against deletion and warns in both directions", () => {
    const base = project(block("x"));
    const local = project();
    local.chapters[1].blocks.push(block("x"));
    const server = project();
    server.chapters.pop();
    const kept = planProjectMerge(base, local, server);
    expect(layout(kept.project)).toEqual([["a"], ["b", "x"]]);
    expect(kept.conflicts).toContain("block.x.deleted");
    const dropped = planProjectMerge(base, server, local);
    expect(layout(dropped.project)).toEqual([["a"]]);
    expect(dropped.conflicts).toContain("block.x.deleted");
  });

  it("merges disjoint drags and reports competing orders of the same group", () => {
    const base = project(...["1", "2", "3", "4"].map(block));
    const local = project(...["2", "1", "3", "4"].map(block));
    const remote = project(...["1", "2", "4", "3"].map(block));
    const independent = planProjectMerge(base, local, remote);
    expect(layout(independent.project)[0]).toEqual(["a", "2", "1", "4", "3"]);
    expect(independent.conflicts).toEqual([]);
    const conflict = planProjectMerge(base, local, project(...["3", "1", "2", "4"].map(block)));
    expect(layout(conflict.project)).toEqual(layout(local));
    expect(conflict.conflicts).toEqual(["chapter.a.blocks.order"]);
  });

  it("preserves reordered tracks and clips, remote insertions, gain, labels and cuts during a swap", () => {
    const base = { ...project(block("x")), tracks: [track("a", clip("x"), clip("u"), clip("v")), track("b", clip("y"))] };
    const local = { ...project({ ...block("x"), note: "note" }), tracks: [
      { ...track("b", { ...clip("x"), start: 8 }), name: "renamed" }, track("a", clip("v"), clip("u"), clip("y")),
    ] };
    const server = { ...project(block("x")), tracks: [
      track("a", { ...clip("x"), cut: [1, 3] }, clip("u"), clip("v"), clip("m"), clip("n")),
      { ...track("b", { ...clip("y"), label: "song" }), gain_db: -3 }, track("c"), track("d"),
    ] };
    const plan = planProjectMerge(freeze(base), freeze(local), freeze(server));
    expect(plan.project.tracks).toEqual([
      { ...track("b", { ...clip("x"), start: 8, cut: [1, 3] }), name: "renamed", gain_db: -3 },
      track("c"), track("d"), track("a", clip("v"), clip("m"), clip("n"), clip("u"), { ...clip("y"), label: "song" }),
    ]);
    expect(plan.project.chapters[0].blocks[0].note).toBe("note");
    expect(plan.conflicts).toEqual([]);
  });

  it("keeps the clip once when its destination or source disappears", () => {
    const base = { ...project(), tracks: [track("a", clip("x")), track("b")] };
    const local = { ...project(), tracks: [track("a"), track("b", clip("x"))] };
    const server = { ...project(), tracks: [track("a", { ...clip("x"), cut: [2, 3] })] };
    const destination = planProjectMerge(base, local, server);
    expect(destination.project.tracks).toEqual([track("a"), track("b", { ...clip("x"), cut: [2, 3] })]);
    expect(destination.conflicts).toContain("track.b.deleted");
    const source = planProjectMerge(base, local, { ...project(), tracks: [track("b")] });
    expect(source.project.tracks).toEqual([track("b", clip("x"))]);
    expect(source.conflicts).toContain("clip.x.deleted");
    const reverse = planProjectMerge(base, server, local);
    expect(reverse.project.tracks).toEqual(server.tracks);
    expect(reverse.conflicts).toContain("clip.x.track");
  });

  it("follows an upload into a new track with the local trim unless the user moved it elsewhere", () => {
    const base = { ...project(), tracks: [track("a", clip("x")), track("b")] };
    const local = { ...project(), tracks: [track("a", { ...clip("x"), cut: [1, 4] }), track("b")] };
    const server = { ...project(), tracks: [track("b"), track("c", clip("z"), { ...clip("x"), start: 8 })] };
    const plan = planProjectMerge(base, local, server);
    expect(plan.project.tracks).toEqual([track("b"), track("c", clip("z"), { ...clip("x"), cut: [1, 4], start: 8 })]);
    expect(plan.conflicts).toEqual([]);
    local.tracks[1].clips = local.tracks[0].clips;
    local.tracks[0].clips = [];
    const moved = planProjectMerge(base, local, server);
    expect(moved.project.tracks).toEqual([track("b", { ...clip("x"), cut: [1, 4], start: 8 }), track("c", clip("z"))]);
    expect(moved.conflicts).toEqual(["clip.x.track"]);
  });

  it("reports a deleted track's incoming upload and does not mix conflicting new objects", () => {
    const base = { ...project(), tracks: [track("a")] };
    const local = project({ ...block("x"), text: "private words" });
    const server = { ...project({ ...block("x"), text: "other words" }), tracks: [track("a", clip("x"))] };
    const plan = planProjectMerge(base, local, server);
    expect(plan.project.tracks).toBeUndefined();
    expect(plan.project.chapters[0].blocks).toEqual(local.chapters[0].blocks);
    expect(plan.conflicts).toEqual(["block.x.added", "clip.x.track", "track.a.deleted"]);
  });
});
