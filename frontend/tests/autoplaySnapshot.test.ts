import { describe, expect, it } from "vitest";
import { changedBlocks, editsAfter, nextPlayable, playable, withLiveBlocks } from "../src/lib/autoplaySnapshot";
import { seekProject, timelineOf } from "../src/lib/transportTimeline";
import type { TransportBlock } from "../src/lib/transportTimeline";
import type { Block, SpeechProject, Take } from "../src/lib/speech";

const take = (n: number, cut: [number, number] | null = null): Take => ({
  n, file: `take-${n}.flac`, duration: cut ? cut[1] - cut[0] : 2, seed: n, temperature: 1, key: `k${n}`, created: 0,
  source: "synth", synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: "one", direction: "",
  fit_stretch: 1, fit_lead: 0, fit_over: false, cut,
});

const block = (id: string, takes: Take[], over: Partial<Block> = {}): Block => ({
  id, speaker: "Анна", voice: null, text: id, direction: "", pause_ms: null, hidden: false, takes,
  active: takes.length ? takes[takes.length - 1].n : null, pinned: null, error: null, note: "", marker: "",
  start: null, end: null, ...over,
});

const project = (blocks: Block[]): SpeechProject => ({
  kind: "speech", version: 1, name: "Книга", created: 0,
  settings: {
    lang: "ru", engine: "higgs", params: { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "random", seed: 42, max_tokens: 0, steps: 8, speed: 1 },
    voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
    qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false, heuristics: [] },
    auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25, lead_into_silence: true,
    room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true, autoplay: false,
    cloud_model: "", cloud_voice: "", cloud_values: {}, lang_voices: {}, one_voice: false,
  },
  cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [],
});

const transportOf = (p: SpeechProject): TransportBlock[] =>
  p.chapters.flatMap((c) => c.blocks.map((b) => {
    const active = b.takes.find((t) => t.n === b.active) ?? null;
    return { id: b.id, speaker: b.speaker, text: b.text, duration: active ? (active.cut ? active.cut[1] - active.cut[0] : active.duration) : null, pauseAfter: b.pause_ms, chapter: c.id, skipped: b.hidden };
  }));

describe("the autoplay run's snapshot against the window's edits", () => {
  it("skips a queued block the window hid or deleted", () => {
    const live = project([block("a", [take(1)]), block("b", [take(1)], { hidden: true }), block("c", [take(1)])]);
    // The run's order starts at index 0 with a playable block, and walks past a hidden one to the next it offers.
    expect(nextPlayable(["a", "b", "c"], 0, live)).toBe("a");
    expect(nextPlayable(["a", "b", "c"], 1, live)).toBe("c");
    // A deleted block is not in the live copy at all, so the run's order skips it too.
    const deleted = project([block("a", [take(1)]), block("c", [take(1)])]);
    expect(playable(null)).toBe(false);
    expect(nextPlayable(["a", "b", "c"], 1, deleted)).toBe("c");
    expect(nextPlayable(["a", "b", "c"], 1, project([block("a", [take(1)]), block("b", [take(1)], { hidden: true }), block("c", [take(1)], { hidden: true })]))).toBeNull();
  });

  it("applies the window's live trim to a queued block it edited", () => {
    const snapshot = project([block("a", [take(1)]), block("b", [take(1)])]);
    const live = project([block("a", [take(1)]), block("b", [take(1, [5, 10])])]);
    const reconciled = withLiveBlocks(snapshot, live, new Set(["b"]));
    expect(reconciled.chapters[0].blocks[1].takes[0].cut).toEqual([5, 10]);
    // The transport's own scale follows the edited trim, so a seek into that block still lands where it sounds.
    const { entries, total } = timelineOf(transportOf(reconciled), { pause_same_ms: 300, pause_switch_ms: 600 }, true);
    expect(entries.map((e) => e.start)).toEqual([0, 2.3]);
    expect(total).toBeCloseTo(7.3);
    expect(seekProject(entries, 4)?.id).toBe("b");
    expect(seekProject(entries, 4)?.offset).toBeCloseTo(1.7);
  });

  it("keeps the fresh job take of a queued block the window did not touch", () => {
    const snapshot = project([block("a", [take(1), take(2)]), block("b", [take(1)])]);
    const live = project([block("a", [take(1)]), block("b", [take(1)])]);
    const reconciled = withLiveBlocks(snapshot, live, new Set(["b"]));
    expect(reconciled.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    // The untouched block still sounds with the job's take 2, not with the editor's older take 1.
    expect(reconciled.chapters[0].blocks[0].active).toBe(2);
  });

  it("finds the blocks whose run data a history step changed, and leaves a note alone", () => {
    // Undo/Redo bypasses the block actions: the run still has to see the trim and the pause it made.
    const before = project([block("a", [take(1)]), block("b", [take(1)]), block("c", [take(1)])]);
    const trimmed = project([block("a", [take(1)]), block("b", [take(1, [1, 2])], { pause_ms: 120 }), block("c", [take(1)])]);
    expect([...changedBlocks(before, trimmed)]).toEqual(["b"]);
    // A cue-timed move changes the block's endpoints, which take part in the synthesis key, so the block can go stale.
    const shifted = project([block("a", [take(1)]), block("b", [take(1)], { start: 5, end: 7 }), block("c", [take(1)])]);
    expect([...changedBlocks(before, shifted)]).toEqual(["b"]);
    // Restored take text changes what the block says, so its saved status can go ready or stale: the run must see it.
    const retexted = project([block("a", [take(1)]), block("b", [take(1)], { text: "two" }), block("c", [take(1)])]);
    expect([...changedBlocks(before, retexted)]).toEqual(["b"]);
    // A language change makes the block stale: the run must not keep sounding its snapshot take.
    const relanged = project([block("a", [take(1)]), block("b", [take(1)], { lang: "en" }), block("c", [take(1)])]);
    expect([...changedBlocks(before, relanged)]).toEqual(["b"]);
    // A note is not the run's data, and a block that disappeared has no take the snapshot could sound.
    const annotated = project([block("a", [take(1)]), block("b", [take(1)], { note: "read slower" }), block("c", [take(1)])]);
    expect(changedBlocks(before, annotated).size).toBe(0);
    expect(changedBlocks(before, project([block("a", [take(1)]), block("c", [take(1)])])).size).toBe(0);
    expect(changedBlocks(before, before).size).toBe(0);
  });

  it("numbers the reader's edits so a take the run reloaded is not mistaken for one", () => {
    // `a` was edited before the run began, `b` and `c` while it was reading: only the latter two ride along.
    const edits = new Map([["a", 4], ["b", 5], ["c", 7]]);
    expect([...editsAfter(edits, 4)]).toEqual(["b", "c"]);
    expect([...editsAfter(edits, 6)]).toEqual(["c"]);
    expect(editsAfter(new Map(), 0).size).toBe(0);
    // The edit made after the completion read started is still part of the run: its number is only compared to the run's.
    expect([...editsAfter(edits, 3)]).toContain("a");
  });

  it("drops an obsolete linked take when playback overlaps a predecessor edit", () => {
    const ready = { state: "ready" as const, key: "k1" };
    const source = block("source", [take(1), take(2)]);
    const linked = block("linked", [take(1)], { match_previous: true });
    const hidden = block("hidden", [], { hidden: true });
    const before = { ...project([source, hidden, linked]), status: { linked: ready } };
    for (const blocks of [
      [{ ...source, active: 1 }, hidden, linked],
      [source, { ...hidden, hidden: false }, linked],
      [hidden, linked],
      [source, hidden, { ...linked, match_previous: false }],
    ]) {
      const after = { ...project(blocks), status: before.status };
      const changes = changedBlocks(before, after);
      expect(changes).toContain("linked");
      expect(withLiveBlocks(before, after, changes).status?.linked.state).toBe("stale");
    }
    const heard = { ...linked, takes: [take(2)], active: 2 };
    const after = { ...project([{ ...source, active: 1 }, heard]), status: { linked: { ...ready, key: "k2" } } };
    expect(withLiveBlocks(before, after, changedBlocks(before, after)).status?.linked.state).toBe("ready");
    const approved = { ...project([{ ...source, active: 1 }, { ...linked, review: "approved" as const }]), status: before.status };
    expect(withLiveBlocks(before, approved, changedBlocks(before, approved)).status?.linked.state).toBe("ready");
  });

  it("drops a block the window deleted from the reconciled model", () => {
    const snapshot = project([block("a", [take(1)]), block("b", [take(1)]), block("c", [take(1)])]);
    const live = project([block("a", [take(1)]), block("c", [take(1)])]);
    const reconciled = withLiveBlocks(snapshot, live, new Set(["b"]));
    // The deleted block has no live copy to stand in: it leaves the scale and the seeks over it.
    expect(reconciled.chapters[0].blocks.map((b) => b.id)).toEqual(["a", "c"]);
    const { entries } = timelineOf(transportOf(reconciled), { pause_same_ms: 300, pause_switch_ms: 600 }, true);
    expect(entries.map((e) => e.id)).toEqual(["a", "c"]);
  });

  it("marks a hidden live block skipped whatever status the window's copy still carries", () => {
    // The window hides a queued block before its save answers: the editor's status still says ready, the studio's own rule
    // (speech::project::status) says skipped, and the run's model must follow the studio or the scale keeps the audio.
    const readyStatus = { a: { state: "ready" as const, key: "ka" }, b: { state: "ready" as const, key: "kb" } };
    const snapshot = { ...project([block("a", [take(1)]), block("b", [take(1)])]), status: readyStatus };
    const live = { ...project([block("a", [take(1)]), block("b", [take(1)], { hidden: true })]), status: readyStatus };
    const reconciled = withLiveBlocks(snapshot, live, new Set(["b"]));
    expect(reconciled.status?.b.state).toBe("skipped");
    expect(snapshot.status?.b.state).toBe("ready");
    const { entries, total } = timelineOf(transportOf(reconciled), { pause_same_ms: 300, pause_switch_ms: 600 }, true);
    expect(entries.map((e) => e.id)).toEqual(["a"]);
    expect(total).toBeCloseTo(2);
  });
});
