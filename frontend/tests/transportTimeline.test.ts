import { describe, expect, it } from "vitest";
import { seekProject, timelineOf } from "../src/lib/transportTimeline";
import type { TransportBlock } from "../src/lib/transportTimeline";

const block = (id: string, speaker: string, duration: number | null, pauseAfter: number | null = null): TransportBlock =>
  ({ id, speaker, text: id, duration, pauseAfter });

const pauses = { pause_same_ms: 300, pause_switch_ms: 600 };

describe("the project on a continuous player's scale", () => {
  it("places blocks one after another with the project's pause by speaker", () => {
    const { entries, total } = timelineOf([block("a", "Анна", 2), block("b", "Анна", 3), block("c", "Пётр", 1)], pauses, true);
    expect(entries.map((e) => [e.start, e.pause])).toEqual([[0, 0.3], [2.3, 0.6], [5.9, 0]]);
    expect(total).toBeCloseTo(6.9);
  });

  it("lets a block's own pause win and starts the next block over a negative one", () => {
    const { entries } = timelineOf([block("a", "Анна", 2, 1500), block("b", "Анна", 2, -200), block("c", "Анна", 2)], pauses, true);
    expect(entries.map((e) => e.start)).toEqual([0, 3.5, 5.5]);
  });

  it("has no pauses when the player is not continuous, and skipped blocks take no time", () => {
    expect(timelineOf([block("a", "Анна", 2), block("b", "Анна", null)], pauses, false).total).toBe(2);
    expect(timelineOf([block("a", "Анна", 2), block("b", "Анна", null), block("c", "Анна", 1)], pauses, true).entries.map((e) => e.start)).toEqual([0, 2.3, 2.3]);
  });

  it("finds the block a moment belongs to and how far into it", () => {
    const { entries } = timelineOf([block("a", "Анна", 2), block("b", "Анна", 3)], pauses, true);
    expect(seekProject(entries, 0.5)).toEqual({ id: "a", offset: 0.5 });
    expect(seekProject(entries, 2.2)).toEqual({ id: "a", offset: 2 });
    const inB = seekProject(entries, 2.5);
    expect(inB?.id).toBe("b");
    expect(inB?.offset ?? 0).toBeCloseTo(0.2);
    expect(seekProject([], 1)).toBeNull();
  });
});
