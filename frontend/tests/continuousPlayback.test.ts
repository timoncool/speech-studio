import { describe, expect, it } from "vitest";
import { CONTINUOUS_KEY, changedBlocks, nextPlayable, playbackOrder, playable, readContinuous, withLiveBlocks, writeContinuous } from "../src/lib/continuousPlayback";
import { seekProject, timelineOf } from "../src/lib/transportTimeline";
import type { TransportBlock } from "../src/lib/transportTimeline";
import type { Block, SpeechProject, Take } from "../src/lib/speech";

describe("the continuous player's setting", () => {
  it("stops at the selected block unless continuous playback is enabled", () => {
    const ids = ["a", "b", "c"];
    expect(playbackOrder(ids, "b", readContinuous(() => ({ getItem: () => null })).on)).toEqual(["b"]);
    expect(playbackOrder(ids, "b", true)).toEqual(["b", "c"]);
    expect(playbackOrder(ids, "deleted", false)).toEqual([]);
    expect(playbackOrder(ids, "deleted", true)).toEqual([]);
  });

  it("reads an on setting and an off one", () => {
    expect(readContinuous(() => ({ getItem: () => "1" }))).toEqual({ on: true, error: null });
    expect(readContinuous(() => ({ getItem: () => "0" }))).toEqual({ on: false, error: null });
    expect(readContinuous(() => ({ getItem: () => null }))).toEqual({ on: false, error: null });
  });

  it("says why a refused read is read as off", () => {
    const refused = () => ({ getItem: () => { throw new Error("storage is blocked"); } });
    expect(readContinuous(refused)).toEqual({ on: false, error: "storage is blocked" });
  });

  it("reports a storage the window cannot even reach", () => {
    const gone = () => { throw new Error("access is denied"); };
    expect(readContinuous(gone)).toEqual({ on: false, error: "access is denied" });
  });

  it("keeps the setting and reports a refused write", () => {
    const kept: Record<string, string> = {};
    expect(writeContinuous(() => ({ setItem: (k, v) => { kept[k] = v; } }), true)).toBeNull();
    expect(kept[CONTINUOUS_KEY]).toBe("1");
    expect(writeContinuous(() => ({ setItem: (k, v) => { kept[k] = v; } }), false)).toBeNull();
    expect(kept[CONTINUOUS_KEY]).toBe("0");
  });

  it("gives the cause back when the setting cannot be kept", () => {
    const refused = () => ({ setItem: () => { throw new Error("quota is full"); } });
    expect(writeContinuous(refused, true)).toBe("quota is full");
  });
});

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

  it("finds the edits that landed while the run's read was in flight", () => {
    const snapshot = project([block("a", [take(1)]), block("b", [take(1)])]);
    const live = project([block("a", [take(1)]), block("b", [take(1, [5, 10])], { hidden: true })]);
    expect([...changedBlocks(snapshot, live)]).toEqual(["b"]);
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
});
