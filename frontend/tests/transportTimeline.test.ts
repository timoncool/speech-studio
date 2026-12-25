import { describe, expect, it } from "vitest";
import { playableOrder, pausePosition, seekProject, timelineOf } from "../src/lib/transportTimeline";
import type { TransportBlock } from "../src/lib/transportTimeline";

const block = (id: string, speaker: string, duration: number | null, pauseAfter: number | null = null): TransportBlock =>
  ({ id, speaker, text: id, duration, pauseAfter });

const pauses = { pause_same_ms: 300, pause_switch_ms: 600 };

describe("the project on a continuous player's scale", () => {
  it("uses existing audio in both directions, without a pause for a missing or hidden block", () => {
    const blocks = [
      block("start", "A", null), block("first", "A", 2), block("middle", "B", null),
      { ...block("hidden", "B", 1), skipped: true }, block("last", "A", 1), block("end", "B", null),
    ];
    expect(playableOrder(blocks, "start")).toEqual(["first", "last"]);
    expect(playableOrder(blocks, "middle")).toEqual(["last"]);
    expect(playableOrder(blocks, "middle", 1, false)).toEqual([]);
    expect(playableOrder(blocks, "first", 1, false)).toEqual(["first"]);
    expect(playableOrder(blocks, "hidden", -1)).toEqual(["first", "last"]);
    expect(playableOrder(blocks, "start", -1)).toEqual([]);
    expect(playableOrder(blocks, "end")).toEqual([]);
    expect(playableOrder(blocks, "deleted")).toEqual([]);
    const scale = timelineOf(blocks, pauses, true);
    expect(scale.entries.map((e) => [e.id, e.pause])).toEqual([["first", 0.3], ["last", 0]]);
    expect(scale.total).toBeCloseTo(3.3);
  });

  it("places blocks one after another with the project's pause by speaker", () => {
    const { entries, total } = timelineOf([block("a", "Анна", 2), block("b", "Анна", 3), block("c", "Пётр", 1)], pauses, true);
    expect(entries.map((e) => [e.start, e.pause])).toEqual([[0, 0.3], [2.3, 0.6], [5.9, 0]]);
    expect(total).toBeCloseTo(6.9);
  });

  it("keeps the export's chapter pause minimum between chapters, without adding it to a written pause", () => {
    // Same speaker, default same-speaker pause 300 ms: across a chapter boundary the export places 2000 ms, not 300.
    const ch1 = { ...block("a", "Анна", 2), chapter: "c1" };
    const ch2 = { ...block("b", "Анна", 2), chapter: "c2" };
    const plain = timelineOf([ch1, ch2], pauses, true);
    expect(plain.entries.map((e) => [e.start, e.pause])).toEqual([[0, 2], [4, 0]]);
    // A written pause shorter than the minimum still waits the minimum…
    const short = timelineOf([{ ...block("a", "Анна", 2, 500), chapter: "c1" }, ch2], pauses, true);
    expect(short.entries[0].pause).toBe(2);
    // …and a written pause longer than it stays as written: the minimum replaces, it does not add.
    const long = timelineOf([{ ...block("a", "Анна", 2, 5000), chapter: "c1" }, ch2], pauses, true);
    expect(long.entries[0].pause).toBe(5);
  });

  it("lets a block's own pause win and starts the next block over a negative one", () => {
    const { entries } = timelineOf([block("a", "Анна", 2, 1500), block("b", "Анна", 2, -200), block("c", "Анна", 2)], pauses, true);
    expect(entries.map((e) => e.start)).toEqual([0, 3.5, 5.5]);
  });

  it("has no pauses when the player is not continuous, and skipped blocks take no time", () => {
    expect(timelineOf([block("a", "Анна", 2), block("b", "Анна", null)], pauses, false).total).toBe(2);
    expect(timelineOf([block("a", "Анна", 2), block("b", "Анна", null), block("c", "Анна", 1)], pauses, true).entries.map((e) => e.start)).toEqual([0, 2.3]);
  });

  it("leaves out a hidden block and takes the pause from the next block that sounds", () => {
    // A is voiced, B is hidden with another speaker and its own take, C is voiced with A's speaker: playback drops B
    // and starts C after the same-speaker pause, so the scale must place C there too.
    const a = block("a", "Анна", 2);
    const hidden: TransportBlock = { id: "b", speaker: "Пётр", text: "b", duration: 2, skipped: true };
    const c = block("c", "Анна", 1);
    const { entries, total } = timelineOf([a, hidden, c], pauses, true);
    expect(entries.map((e) => [e.id, e.start, e.pause])).toEqual([["a", 0, 0.3], ["c", 2.3, 0]]);
    expect(total).toBeCloseTo(3.3);
    // A seek into the pause between A and C keeps what is left of it, not of a pause chosen by the hidden speaker.
    const hit = seekProject(entries, 2.2);
    expect(hit?.id).toBe("a");
    expect(hit?.offset).toBe(2);
    expect(hit?.pauseLeft ?? 0).toBeCloseTo(0.1);
  });

  it("finds the block a moment belongs to and how far into it", () => {
    const { entries } = timelineOf([block("a", "Анна", 2), block("b", "Анна", 3)], pauses, true);
    expect(seekProject(entries, 0.5)).toEqual({ id: "a", offset: 0.5, pauseLeft: 0 });
    const inPause = seekProject(entries, 2.2);
    expect(inPause?.id).toBe("a");
    expect(inPause?.offset).toBe(2);
    expect(inPause?.pauseLeft ?? 0).toBeCloseTo(0.1);
    const inB = seekProject(entries, 2.5);
    expect(inB?.id).toBe("b");
    expect(inB?.offset ?? 0).toBeCloseTo(0.2);
    expect(inB?.pauseLeft).toBe(0);
    expect(seekProject([], 1)).toBeNull();
  });

  it("carries what is left of the pause between two blocks into a seek that lands in it", () => {
    // Blocks a (2 s, Анна) and b (1 s, Пётр) are 600 ms apart: a seek to 2.3 s is 300 ms before b, not a full pause.
    const { entries } = timelineOf([block("a", "Анна", 2), block("b", "Пётр", 1)], pauses, true);
    const hit = seekProject(entries, 2.3);
    expect(hit?.id).toBe("a");
    expect(hit?.offset).toBe(2);
    expect(hit?.pauseLeft ?? 0).toBeCloseTo(0.3);
  });

  it("tracks the player's own position through the pause before the next block", () => {
    // The transport keeps its clock and slider between two blocks: the paused moment moves toward b as the pause drains.
    const { entries } = timelineOf([block("a", "Анна", 2), block("b", "Анна", 3)], pauses, true);
    expect(pausePosition(entries[1], 300)).toBeCloseTo(2);
    expect(pausePosition(entries[1], 150)).toBeCloseTo(2.15);
    expect(pausePosition(entries[1], 0)).toBe(2.3);
    expect(pausePosition(entries[1], -20)).toBe(2.3);
  });

  it("lands past the end on the last block that sounds, not on a hidden trailing one", () => {
    // The project ends with a hidden block: it has no take, so the slider's maximum must not seek to it.
    const { entries, total } = timelineOf([block("a", "Анна", 2), block("b", "Анна", null)], pauses, true);
    expect(total).toBeCloseTo(2);
    expect(seekProject(entries, total)).toEqual({ id: "a", offset: 2, pauseLeft: 0 });
  });

  it("has nothing to land on when no block sounds", () => {
    expect(seekProject(timelineOf([block("a", "Анна", null)], pauses, true).entries, 0)).toBeNull();
    expect(seekProject([], 3)).toBeNull();
  });
});
