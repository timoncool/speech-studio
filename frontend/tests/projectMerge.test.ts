import { describe, expect, it } from "vitest";
import { rebaseProject } from "../src/lib/projectMerge";
import { cloneProject } from "../src/lib/blockEdits";
import type { Block, DictEntry, QcSettings, SpeechParams, SpeechProject, SpeechSettings, Take, Track, TrackClip } from "../src/lib/speech";

const take = (n: number): Take => ({
  n, file: `take-${n}.flac`, duration: 2, seed: n, temperature: 1, key: `k${n}`, created: 0, source: "synth",
  synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: "one", direction: "", fit_stretch: 1,
  fit_lead: 0, fit_over: false,
});

const block = (id: string, text: string, takes: Take[] = []): Block => ({
  id, speaker: "Анна", voice: null, text, direction: "", pause_ms: null, hidden: false, takes, active: takes.length ? 1 : null,
  pinned: null, error: null, note: "", marker: "", start: null, end: null,
});

const params = (temperature = 1): SpeechParams => ({
  temperature, top_k: 50, top_p: 0.95, seed_mode: "random", seed: 42, max_tokens: 0, steps: 8, speed: 1,
});
const qc = (takes = 1): QcSettings => ({ asr_check: false, strictness: "normal", takes, similarity: false, heuristics: ["defect"] });
const settings = (over: Partial<SpeechSettings> = {}): SpeechSettings => ({
  lang: "ru", engine: "higgs", params: params(), voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
  qc: qc(), auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25,
  lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true,
  autoplay: false, cloud_model: "", cloud_voice: "", cloud_values: {}, lang_voices: {}, one_voice: false, ...over,
});

const rule = (id: string, say: string): DictEntry => ({ id, enabled: true, kind: "word", find: id, say, case_sensitive: false, whole_word: true, lang: "", voice: "", engine: "", note: "", source: "" });

function project(blocks: Block[], extra: Partial<SpeechProject> = {}): SpeechProject {
  return {
    kind: "speech", version: 1, name: "Книга", created: 0, settings: settings(),
    cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [], ...extra,
  };
}

describe("the window's edits on top of a project a job saved meanwhile", () => {
  it("keeps the job's new take while the window's text change wins", () => {
    const base = project([block("a", "one", [take(1)])]);
    const local = project([block("a", "two", [take(1)])]);
    const server = project([block("a", "one", [take(1), take(2)])], { status: { a: { state: "ready", key: "k2" } } });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks[0].text).toBe("two");
    expect(merged.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    expect(merged.status?.a.state).toBe("ready");
  });

  it("keeps the job's new take and the window's trim of an older one, with a reference that exists", () => {
    // The window trimmed take 1 while the job appended and activated take 2: both the trim and the new take stay, and
    // active points at a take the merged block really has.
    const trimmed = { ...take(1), cut: [0.5, 1.5] as [number, number] };
    const base = project([block("a", "one", [take(1)])]);
    const local = project([block("a", "one", [trimmed])]);
    const server = project([{ ...block("a", "one", [take(1), take(2)]), active: 2 }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.takes.map((t) => t.n)).toEqual([1, 2]);
    expect(merged.takes[0].cut).toEqual([0.5, 1.5]);
    expect(merged.active).toBe(2);
    expect(merged.pinned).toBeNull();
  });

  it("keeps an approval on the take the reader approved while the job selected its new take", () => {
    // The reader approved take 1, then the job appended take 2 and selected it before the window's autosave: adopting
    // take 2 would mark a take nobody reviewed as ready, and the export would use it.
    const base = project([block("a", "one", [take(1)])]);
    const local = project([{ ...block("a", "one", [take(1)]), review: "approved" }]);
    const server = project([{ ...block("a", "one", [take(1), take(2)]), active: 2 }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.review).toBe("approved");
    expect(merged.active).toBe(1);
  });

  it("keeps a pin on the take it names when the job selected its new take", () => {
    // The reader pinned take 1, then the job appended take 2 and selected it before the window's autosave: playback and
    // export must stay on the pinned take, not on the job's newer selection.
    const base = project([block("a", "one", [take(1)])]);
    const local = project([{ ...block("a", "one", [take(1)]), pinned: 1 }]);
    const server = project([{ ...block("a", "one", [take(1), take(2)]), active: 2 }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.pinned).toBe(1);
    expect(merged.active).toBe(1);
  });

  it("lets the window's take choice win while the job appends another take", () => {
    const base = project([block("a", "one", [take(1), take(2)])]);
    const local = project([{ ...block("a", "one", [take(1), take(2)]), active: 2 }]);
    const server = project([block("a", "one", [take(1), take(2), take(3)])]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.takes.map((t) => t.n)).toEqual([1, 2, 3]);
    expect(merged.active).toBe(2);
  });

  it("reconciles a take reference the merged set does not hold", () => {
    // A dangling reference must never be saved: validate rejects the whole project and recovery would reload over the
    // window's work. A window reference that exists falls back to the window's take, one that does not goes to none.
    const base = project([{ ...block("a", "one", [take(1)]), active: 1, pinned: 1 }]);
    const mine = project([{ ...block("a", "one", [take(1)]), active: 1, pinned: 1 }]);
    const server = project([{ ...block("a", "one", [take(1)]), active: 7, pinned: 7 }]);
    const repaired = rebaseProject(base, mine, server).chapters[0].blocks[0];
    expect(repaired.active).toBe(1);
    expect(repaired.pinned).toBe(1);
    const dangling = project([{ ...block("a", "one", [take(1)]), active: 7, pinned: 7 }]);
    const dropped = rebaseProject(base, dangling, mine).chapters[0].blocks[0];
    expect(dropped.active).toBeNull();
    expect(dropped.pinned).toBeNull();
  });

  it("keeps a block the agent added and drops one the window deleted", () => {
    const base = project([block("a", "one"), block("b", "two")]);
    const local = project([block("a", "one (edited)")]);
    const server = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a", "c"]);
    expect(merged.chapters[0].blocks[0].text).toBe("one (edited)");
  });

  it("honours the server's deletion of a block the window did not change", () => {
    const base = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    const local = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    const server = project([block("a", "one"), block("c", "three")]);
    expect(rebaseProject(base, local, server).chapters[0].blocks.map((b) => b.id)).toEqual(["a", "c"]);
  });

  it("merges sound tracks and their clips by identity", () => {
    // The window moved t1's clip while another window uploaded t2 and appended a clip to t1: neither may be dropped by the
    // window's whole-array change.
    const clip = (id: string, start: number): TrackClip => ({ id, file: `${id}.wav`, label: id, start, duration: 5, cut: null });
    const track = (id: string, clips: TrackClip[]): Track => ({ id, name: id, gain_db: 0, muted: false, clips });
    const base = project([block("a", "one")], { tracks: [track("t1", [clip("c1", 0)])] });
    const local = project([block("a", "one")], { tracks: [track("t1", [clip("c1", 5)])] });
    const server = project([block("a", "one")], { tracks: [track("t1", [clip("c1", 0), clip("c2", 6)]), track("t2", [clip("c3", 0)])] });
    const merged = rebaseProject(base, local, server);
    expect(merged.tracks?.map((t) => t.id)).toEqual(["t1", "t2"]);
    expect(merged.tracks?.[0].clips.map((c) => [c.id, c.start])).toEqual([["c1", 5], ["c2", 6]]);
    expect(merged.tracks?.[1].clips.map((c) => c.id)).toEqual(["c3"]);
  });

  it("keeps a block voice with the engine it was chosen for when another author changed the block's engine", () => {
    // This window changed the block's Supertonic preset F1 -> M2 while another window switched the block to Qwen with its
    // own voice: saving M2 under qwen3-tts would be a voice that engine does not have.
    const base = project([{ ...block("a", "one"), engine: null, voice: "F1" }]);
    const local = project([{ ...block("a", "one"), engine: null, voice: "M2" }]);
    const server = project([{ ...block("a", "one"), engine: "qwen3-tts", voice: "vivian" }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.engine).toBe("qwen3-tts");
    expect(merged.voice).toBe("vivian");
  });

  it("keeps the project voice with the engine it was chosen for when another author changed the engine", () => {
    const base = project([block("a", "one")], { settings: settings({ engine: "supertonic", voice: "F1" }) });
    const local = project([block("a", "one")], { settings: settings({ engine: "supertonic", voice: "M2" }) });
    const server = project([block("a", "one")], { settings: settings({ engine: "qwen3-tts", voice: "vivian" }) });
    const merged = rebaseProject(base, local, server);
    expect(merged.settings.engine).toBe("qwen3-tts");
    expect(merged.settings.voice).toBe("vivian");
  });

  it("merges project dictionary rules by identity", () => {
    // The window edited rule r1 while another author added r2: the edit wins and the addition survives instead of the whole
    // local list replacing the server's.
    const rule = (id: string, say: string): DictEntry => ({ id, enabled: true, kind: "word", find: id, say, case_sensitive: false, whole_word: true, lang: "", voice: "", engine: "", note: "", source: "" });
    const base = project([block("a", "one")], { dictionary: [rule("r1", "cat")] });
    const local = project([block("a", "one")], { dictionary: [rule("r1", "kot")] });
    const server = project([block("a", "one")], { dictionary: [rule("r1", "cat"), rule("r2", "dog")] });
    const merged = rebaseProject(base, local, server);
    expect(merged.dictionary.map((e) => [e.id, e.say])).toEqual([["r1", "kot"], ["r2", "dog"]]);
  });

  it("keeps a deliberate local engine-and-voice pair when the conflict is elsewhere", () => {
    // The window moved a block to Qwen with its voice while another author only renamed the project: the pair stays.
    const base = project([block("a", "one")], { settings: settings({ engine: "supertonic" }) });
    const local = project([{ ...block("a", "one"), engine: "qwen3-tts", voice: "vivian" }], { settings: settings({ engine: "supertonic" }) });
    const server = project([block("a", "one")], { name: "renamed", settings: settings({ engine: "supertonic" }) });
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.engine).toBe("qwen3-tts");
    expect(merged.voice).toBe("vivian");
  });

  it("follows a block another author moved between chapters", () => {
    // The server moved a into the second chapter while the window only renamed the project: the narration order follows.
    const base = project([], { chapters: [
      { id: "c1", title: "", blocks: [block("a", "one")] },
      { id: "c2", title: "", blocks: [block("b", "two")] },
    ] });
    const local = project([], { name: "renamed", chapters: [
      { id: "c1", title: "", blocks: [block("a", "one")] },
      { id: "c2", title: "", blocks: [block("b", "two")] },
    ] });
    const server = project([], { chapters: [
      { id: "c1", title: "", blocks: [] },
      { id: "c2", title: "", blocks: [block("b", "two"), block("a", "one")] },
    ] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.blocks.map((b) => b.id))).toEqual([[], ["b", "a"]]);
  });

  it("puts a block moved into a server-added chapter there once", () => {
    const base = project([], { chapters: [{ id: "c1", title: "", blocks: [block("a", "one")] }] });
    const local = project([], { name: "renamed", chapters: [{ id: "c1", title: "", blocks: [block("a", "one")] }] });
    const server = project([], { chapters: [
      { id: "c1", title: "", blocks: [] },
      { id: "c2", title: "", blocks: [block("a", "one")] },
    ] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.blocks.map((b) => b.id))).toEqual([[], ["a"]]);
  });

  it("keeps the window's own move when another author moved the block too", () => {
    // The window moved a to c3 and the server moved it to c2: the window's move wins and the block appears once.
    const chapter = (id: string, blocks: Block[]) => ({ id, title: "", blocks });
    const base = project([], { chapters: [chapter("c1", [block("a", "one")]), chapter("c2", []), chapter("c3", [])] });
    const local = project([], { name: "renamed", chapters: [chapter("c1", []), chapter("c2", []), chapter("c3", [block("a", "one")])] });
    const server = project([], { chapters: [chapter("c1", []), chapter("c2", [block("a", "one")]), chapter("c3", [])] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.blocks.map((b) => b.id))).toEqual([[], [], ["a"]]);
  });

  it("does not duplicate a block the window moved into a chapter the server added", () => {
    const chapter = (id: string, blocks: Block[]) => ({ id, title: "", blocks });
    const base = project([], { chapters: [chapter("c1", [block("a", "one")])] });
    const local = project([], { chapters: [chapter("c1", []), chapter("c2", [block("a", "one")])] });
    const server = project([], { chapters: [chapter("c1", []), chapter("c2", [block("a", "one")])] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.blocks.map((b) => b.id))).toEqual([[], ["a"]]);
  });

  it("clears an incoming approval when the window's pin selects another take", () => {
    const base = project([block("a", "one", [take(1), take(2)])]);
    const local = project([{ ...block("a", "one", [take(1), take(2)]), pinned: 1 }]);
    const server = project([{ ...block("a", "one", [take(1), take(2)]), active: 2, review: "approved" as const }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.active).toBe(1);
    expect(merged.review).toBe("");
  });

  it("follows another author's dictionary reordering when the window did not reorder", () => {
    const base = project([block("a", "one")], { dictionary: [rule("r1", "cat"), rule("r2", "dog")] });
    const local = project([block("a", "one")], { name: "renamed", dictionary: [rule("r1", "cat"), rule("r2", "dog")] });
    const server = project([block("a", "one")], { dictionary: [rule("r2", "dog"), rule("r1", "cat")] });
    const merged = rebaseProject(base, local, server);
    expect(merged.dictionary.map((e) => e.id)).toEqual(["r2", "r1"]);
  });

  it("leaves the window's working copy untouched when a block voice is dropped", () => {
    const base = project([block("a", "one")], { settings: settings({ engine: "supertonic" }) });
    const mine = { ...block("x", "x"), voice: "M2" };
    const local = project([block("a", "one"), mine], { settings: settings({ engine: "supertonic" }) });
    const server = project([block("a", "one")], { settings: settings({ engine: "qwen3-tts" }) });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks.find((b) => b.id === "x")?.voice).toBeNull();
    expect(mine.voice).toBe("M2");
  });

  it("keeps a block voice with the effective engine it was chosen under", () => {
    // The window picked a voice for a block that inherited the project's Supertonic engine while another author switched the
    // project to Qwen: the inherited voice cannot be saved under the new engine.
    const base = project([block("a", "one")], { settings: settings({ engine: "supertonic" }) });
    const local = project([{ ...block("a", "one"), voice: "M2" }], { settings: settings({ engine: "supertonic" }) });
    const server = project([{ ...block("a", "one"), voice: "vivian" }], { settings: settings({ engine: "qwen3-tts" }) });
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.voice).toBe("vivian");
  });

  it("keeps a voice with the engine it belongs to when another author changed the engine", () => {
    // This window changed Anna's Supertonic preset F1 -> M2 while another window switched Anna to Higgs and cleared the
    // preset: saving M2 with Higgs would be a voice Higgs cannot use.
    const base = project([block("a", "one")], { cast: { An: "F1" }, cast_engines: { An: "supertonic" } });
    const local = project([block("a", "one")], { cast: { An: "M2" }, cast_engines: { An: "supertonic" } });
    const server = project([block("a", "one")], { cast: {}, cast_engines: { An: "higgs" } });
    const merged = rebaseProject(base, local, server);
    expect(merged.cast_engines?.An).toBe("higgs");
    expect(merged.cast.An).toBeUndefined();
  });

  it("restores kept blocks in their order when another author deleted several of them", () => {
    // a and b were both changed here and deleted there: inserting both at one cursor would reverse the narration.
    const base = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    const local = project([block("a", "one edited"), block("b", "two edited"), block("c", "three")]);
    const server = project([block("c", "three")]);
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a", "b", "c"]);
  });

  it("keeps a block the window changed although the server deleted it", () => {
    const base = project([block("a", "one"), block("b", "two")]);
    const local = project([block("a", "one"), block("b", "two (kept)")]);
    const server = project([block("a", "one")]);
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks.map((b) => [b.id, b.text])).toEqual([["a", "one"], ["b", "two (kept)"]]);
  });

  it("places a server insertion that leads the block order before the window's appended block", () => {
    // The window appended `ending` while another author inserted `introduction` above the first block: both additions stand,
    // the leading one in front, not after the window's tail.
    const base = project([block("a", "one")]);
    const local = project([block("a", "one"), block("ending", "tail")]);
    const server = project([block("introduction", "intro"), block("a", "one")]);
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["introduction", "a", "ending"]);
  });

  it("places a server chapter insertion that leads the chapter order before the window's appended chapter", () => {
    const base = project([], { chapters: [{ id: "c1", title: "", blocks: [block("a", "one")] }] });
    const local = project([], { chapters: [
      { id: "c1", title: "", blocks: [block("a", "one")] },
      { id: "c2", title: "", blocks: [block("ending", "tail")] },
    ] });
    const server = project([], { chapters: [
      { id: "intro", title: "", blocks: [block("introduction", "intro")] },
      { id: "c1", title: "", blocks: [block("a", "one")] },
    ] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.id)).toEqual(["intro", "c1", "c2"]);
  });

  it("follows the server's block order when the window did not reorder", () => {
    const base = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    const local = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    const server = project([block("c", "three"), block("a", "one"), block("b", "two")]);
    expect(rebaseProject(base, local, server).chapters[0].blocks.map((b) => b.id)).toEqual(["c", "a", "b"]);
  });

  it("keeps the window's block order when the window reordered", () => {
    const base = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    const local = project([block("b", "two"), block("a", "one"), block("c", "three")]);
    const server = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    expect(rebaseProject(base, local, server).chapters[0].blocks.map((b) => b.id)).toEqual(["b", "a", "c"]);
  });

  it("drops a chapter the server deleted unless the window changed it", () => {
    const chapter = (id: string, text: string) => ({ id, title: "", blocks: [block(`${id}-block`, text)] });
    const base = { ...project([]), chapters: [chapter("one", "first"), chapter("two", "second")] };
    const untouched = { ...project([]), chapters: [chapter("one", "first"), chapter("two", "second")] };
    const server = { ...project([]), chapters: [chapter("one", "first")] };
    expect(rebaseProject(base, untouched, server).chapters.map((c) => c.id)).toEqual(["one"]);
    const changed = { ...project([]), chapters: [chapter("one", "first"), chapter("two", "second (edited)")] };
    expect(rebaseProject(base, changed, server).chapters.map((c) => c.id)).toEqual(["one", "two"]);
  });

  it("keeps a chapter the server added", () => {
    const base = project([block("a", "one")]);
    const local = project([block("a", "one")]);
    const server = { ...project([block("a", "one")]), chapters: [project([block("a", "one")]).chapters[0], { id: "c2", title: "", blocks: [block("b", "two")] }] };
    expect(rebaseProject(base, local, server).chapters.map((c) => c.id)).toEqual(["c", "c2"]);
  });

  it("keeps a block another window inserted in its server place", () => {
    const base = project([block("a", "one"), block("b", "two")]);
    const local = project([block("a", "one (edited)"), block("b", "two")]);
    const server = project([block("a", "one"), block("x", "inserted"), block("b", "two")]);
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a", "x", "b"]);
    expect(merged.chapters[0].blocks[0].text).toBe("one (edited)");
  });

  it("finds a block moved into another chapter by its project-wide identity and keeps the job's take", () => {
    const chapter = (id: string, blocks: Block[]) => ({ id, title: "", blocks });
    const base = { ...project([]), chapters: [chapter("one", [block("a", "one", [take(1)])]), chapter("two", [])] };
    const local = { ...project([]), chapters: [chapter("one", []), chapter("two", [block("a", "one", [{ ...take(1), cut: [0.5, 1.5] as [number, number] }])])] };
    const server = { ...project([]), chapters: [chapter("one", [{ ...block("a", "one", [take(1), take(2)]), active: 2 }]), chapter("two", [])] };
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.blocks.map((b) => b.id))).toEqual([[], ["a"]]);
    expect(merged.chapters[1].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    expect(merged.chapters[1].blocks[0].active).toBe(2);
  });

  it("keeps a chapter another window inserted in its server place", () => {
    const chapter = (id: string) => ({ id, title: "", blocks: [block(`${id}-block`, id)] });
    const base = { ...project([]), chapters: [chapter("one"), chapter("three")] };
    const local = { ...project([]), chapters: [chapter("one"), chapter("three")] };
    const server = { ...project([]), chapters: [chapter("one"), chapter("two"), chapter("three")] };
    expect(rebaseProject(base, local, server).chapters.map((c) => c.id)).toEqual(["one", "two", "three"]);
  });

  it("takes the settings and the dictionary from whoever changed them", () => {
    const base = project([block("a", "one")], { settings: settings({ params: params(1) }) });
    const local = project([block("a", "one")], {
      settings: settings({ params: params(0.7) }),
      dictionary: [{ id: "d1", enabled: true, kind: "word", find: "кот", say: "кот", case_sensitive: false, whole_word: true, lang: "", voice: "", engine: "", note: "", source: "" }],
    });
    const server = project([block("a", "one")], {
      settings: settings({ params: params(1), pause_same_ms: 500 }),
    });
    const merged = rebaseProject(base, local, server);
    expect(merged.settings.params.temperature).toBe(0.7);
    expect(merged.settings.pause_same_ms).toBe(500);
    expect(merged.dictionary).toHaveLength(1);
  });

  it("does not let the window's own working copy change the settings the merge compares", () => {
    // An edit changes the settings in place; the base must not see that, or the merge reads it as the server's change.
    const base = project([block("a", "one")]);
    const local = cloneProject(base);
    local.settings.params.temperature = 0.7;
    local.settings.qc.takes = 5;
    const server = project([block("a", "one")], { settings: settings({ params: params(1) }) });
    const merged = rebaseProject(base, local, server);
    expect(merged.settings.params.temperature).toBe(0.7);
    expect(merged.settings.qc.takes).toBe(5);
    expect(base.settings.params.temperature).toBe(1);
    expect(base.settings.qc.takes).toBe(1);
  });

  it("merges the casting speaker by speaker, keeping another author's assignments", () => {
    const base = project([block("a", "one")], { cast: { Anna: "voice-1" }, cast_engines: { Anna: "higgs" } });
    const local = project([block("a", "one")], { cast: { Anna: "voice-2" }, cast_engines: { Anna: "qwen" } });
    const server = project([block("a", "one")], { cast: { Anna: "voice-1", Boris: "voice-3" }, cast_engines: { Anna: "higgs", Boris: "higgs" } });
    const merged = rebaseProject(base, local, server);
    expect(merged.cast).toEqual({ Anna: "voice-2", Boris: "voice-3" });
    expect(merged.cast_engines).toEqual({ Anna: "qwen", Boris: "higgs" });
  });

  it("drops a speaker this window uncast without dropping another author's casting", () => {
    const base = project([block("a", "one")], { cast: { Anna: "voice-1" } });
    const local = project([block("a", "one")], { cast: {} });
    const server = project([block("a", "one")], { cast: { Anna: "voice-1", Boris: "voice-3" } });
    const merged = rebaseProject(base, local, server);
    expect(merged.cast).toEqual({ Boris: "voice-3" });
  });

  it("leaves a project it did not change exactly as the server has it", () => {
    const base = project([block("a", "one")]);
    const server = project([block("a", "one", [take(1)])], { name: "renamed", status: { a: { state: "ready", key: "k1" } } });
    const merged = rebaseProject(base, base, server);
    expect(merged.name).toBe("renamed");
    expect(merged.chapters[0].blocks[0].takes).toHaveLength(1);
    expect(merged.status?.a.state).toBe("ready");
  });

  it("binds an approval that came with the job to the take it named", () => {
    const base = project([block("a", "one", [take(1), take(2)])]);
    const local = project([block("a", "one", [take(1), take(2)])]);
    const server = project([{ ...block("a", "one", [take(1), take(2)]), active: 2, review: "approved" as const }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.review).toBe("approved");
    expect(merged.active).toBe(2);
  });

  it("drops the job's approval when the window chose another take meanwhile", () => {
    const base = project([block("a", "one", [take(1), take(2)])]);
    const local = project([{ ...block("a", "one", [take(1), take(2)]), active: 2 }]);
    const server = project([{ ...block("a", "one", [take(1), take(2)]), active: 1, review: "approved" as const }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.review).toBe("");
    expect(merged.active).toBe(2);
  });

  it("keeps a block this window deleted out of a chapter the server moved it to", () => {
    const chapter = (id: string, blocks: Block[]) => ({ id, title: "", blocks });
    const base = project([], { chapters: [chapter("c1", [block("a", "one")]), chapter("c2", [])] });
    const local = project([], { chapters: [chapter("c1", []), chapter("c2", [])] });
    const server = project([], { chapters: [chapter("c1", []), chapter("c2", [block("a", "one")])] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.blocks.map((b) => b.id))).toEqual([[], []]);
  });

  it("installs a block the server moved with the window's edits", () => {
    const chapter = (id: string, blocks: Block[]) => ({ id, title: "", blocks });
    const base = project([], { chapters: [chapter("c1", [block("a", "one")]), chapter("c2", [])] });
    const local = project([], { chapters: [chapter("c1", [block("a", "edited")]), chapter("c2", [])] });
    const server = project([], { chapters: [chapter("c1", []), chapter("c2", [block("a", "one")])] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[1].blocks[0].text).toBe("edited");
  });

  it("rebases a chapter the server deleted but the window kept", () => {
    const chapter = (id: string, blocks: Block[]) => ({ id, title: "", blocks });
    const base = project([], { chapters: [chapter("c1", [block("a", "one", [take(1)])]), chapter("c2", [])] });
    const local = project([], { chapters: [chapter("c1", []), chapter("c2", [block("a", "one", [take(1)])])] });
    const server = project([], { chapters: [chapter("c1", [block("a", "one", [take(1), take(2)])])] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[1].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("keeps the window's dictionary order and places the server's new rule", () => {
    const base = project([block("a", "one")], { dictionary: [rule("r1", "cat"), rule("r2", "dog")] });
    const local = project([block("a", "one")], { dictionary: [rule("r2", "dog"), rule("r1", "cat")] });
    const server = project([block("a", "one")], { dictionary: [rule("r1", "cat"), rule("r2", "dog"), rule("r3", "fox")] });
    const merged = rebaseProject(base, local, server);
    expect(merged.dictionary.map((e) => e.id)).toEqual(["r2", "r3", "r1"]);
  });

  it("drops a speaker's voice chosen under an engine the merge changes", () => {
    const base = project([block("a", "one")], { settings: settings({ engine: "supertonic" }), cast: { Anna: "F1" } });
    const local = project([block("a", "one")], { settings: settings({ engine: "supertonic" }), cast: { Anna: "M2" } });
    const server = project([block("a", "one")], { settings: settings({ engine: "qwen3-tts" }), cast: {} });
    const merged = rebaseProject(base, local, server);
    expect(merged.cast.Anna).toBeUndefined();
  });

  it("clears a new block's voice when the merge changes its inherited engine", () => {
    const base = project([block("a", "one")], { settings: settings({ engine: "supertonic" }) });
    const local = project([block("a", "one"), { ...block("x", "x"), voice: "M2" }], { settings: settings({ engine: "supertonic" }) });
    const server = project([block("a", "one")], { settings: settings({ engine: "qwen3-tts" }) });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks.find((b) => b.id === "x")?.voice).toBeNull();
  });
});

describe("the recovery keeps the book's structure and settings whole", () => {
  const chapterOf = (id: string, blocks: Block[]) => ({ id, title: "", blocks });

  it("drops a chapter the server deleted once its blocks followed the moves out", () => {
    const base = project([], { chapters: [chapterOf("c1", [block("a", "one", [take(1)]), block("b", "bee", [take(1)])]), chapterOf("c2", [block("c", "see", [take(1)])])] });
    const local = project([], { chapters: [chapterOf("c1", [block("a", "edited", [take(1)]), block("b", "bee", [take(1)])]), chapterOf("c2", [block("c", "see", [take(1)])])] });
    const server = project([], { chapters: [chapterOf("c2", [block("c", "see", [take(1)]), block("a", "one", [take(1)]), block("b", "bee", [take(1)])])] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.id)).toEqual(["c2"]);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["c", "a", "b"]);
    expect(merged.chapters[0].blocks[1].text).toBe("edited");
  });

  it("keeps a block the server moved into a chapter the window deleted", () => {
    const base = project([], { chapters: [chapterOf("c1", [block("a", "one", [take(1)])]), chapterOf("c2", [])] });
    const local = project([], { chapters: [chapterOf("c1", [block("a", "one", [take(1)])])] });
    const server = project([], { chapters: [chapterOf("c1", []), chapterOf("c2", [block("a", "one", [take(1), take(2)])])] });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters.map((c) => c.id)).toEqual(["c1"]);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a"]);
    // The job's take still rides along into the block the window kept its chapter for.
    expect(merged.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("merges the QC options and the sampling field by field", () => {
    const base = project([block("a", "one")], { settings: settings() });
    const local = project([block("a", "one")], { settings: settings({ qc: qc(3) }) });
    const server = project([block("a", "one")], { settings: settings({ qc: { ...qc(1), strictness: "strict", asr_check: true }, params: params(0.7) }) });
    const merged = rebaseProject(base, local, server);
    expect(merged.settings.qc.takes).toBe(3);
    expect(merged.settings.qc.strictness).toBe("strict");
    expect(merged.settings.qc.asr_check).toBe(true);
    expect(merged.settings.params.temperature).toBe(0.7);
    expect(base.settings.qc.takes).toBe(1);
  });
  it("keeps a cleared approval while merging a job's new takes", () => {
    const base = project([{ ...block("a", "one", [take(1)]), approved_take: 1 }]);
    const local = project([{ ...block("a", "one", [take(1)]), approved_take: null }]);
    const server = project([{ ...block("a", "one", [take(1), take(2)]), approved_take: 1, active: 2 }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.approved_take).toBeNull();
    expect(merged.takes.map((item) => item.n)).toEqual([1, 2]);
  });
  it("preserves an untouched approved reference when a job appends a take", () => {
    const base = project([{ ...block("a", "one", [take(1)]), approved_take: 1 }]);
    const local = project([{ ...block("a", "two", [take(1)]), approved_take: 1 }]);
    const server = project([{ ...block("a", "one", [take(1), take(2)]), approved_take: 1, active: 2 }]);
    const merged = rebaseProject(base, local, server).chapters[0].blocks[0];
    expect(merged.approved_take).toBe(1);
    expect(merged.text).toBe("two");
    expect(merged.takes.map((item) => item.n)).toEqual([1, 2]);
  });
});