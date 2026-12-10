import { describe, expect, it } from "vitest";
import { dropSkipped, gapSlices, queueMove } from "../src/lib/playbackQueue";
import type { BlockState } from "../src/lib/speech";

const pending: BlockState = "pending";
const ready: BlockState = "ready";

describe("what the queue does with its head when nothing sounds", () => {
  it("waits while a voicing run may still give the head its take, instead of leaving the queue with no timer", () => {
    // Regression: the queue used to look once and, with the block not voiced yet, neither move nor reschedule — a run
    // that finished a moment later never started the next block.
    expect(queueMove({ state: pending, hasTake: false }, true)).toBe("wait");
    expect(queueMove({ state: "stale", hasTake: true }, true)).toBe("wait");
    // The run voices that block: the next look plays it.
    expect(queueMove({ state: ready, hasTake: true }, true)).toBe("play");
  });

  it("plays a ready block and drops one that is gone or skipped", () => {
    expect(queueMove({ state: ready, hasTake: true }, false)).toBe("play");
    expect(queueMove(null, false)).toBe("skip");
    expect(queueMove({ state: "skipped", hasTake: false }, true)).toBe("skip");
  });

  it("stops when the head has no take and nothing is voicing it", () => {
    expect(queueMove({ state: pending, hasTake: false }, false)).toBe("stop");
    expect(queueMove({ state: "failed", hasTake: false }, false)).toBe("stop");
    expect(queueMove({ state: ready, hasTake: false }, false)).toBe("stop");
    expect(queueMove({ state: ready, hasTake: false }, true)).toBe("wait");
  });
});

describe("the hidden heads of a queue", () => {
  it("leaves the skipped heads out before the pause to the next audible block is measured", () => {
    const skipped = (id: string) => id === "hidden" || id === "gone";
    expect(dropSkipped(["a", "hidden", "c"], skipped)).toEqual(["a", "hidden", "c"]);
    expect(dropSkipped(["hidden", "gone", "c"], skipped)).toEqual(["c"]);
    expect(dropSkipped(["hidden", "gone"], skipped)).toEqual([]);
    expect(dropSkipped([], skipped)).toEqual([]);
  });
});

describe("the slices of a pause between two blocks", () => {
  const sum = (parts: number[]) => parts.reduce((s, x) => s + x, 0);

  it("adds up to the whole pause, so the heard gap is as long as the scale says", () => {
    expect(gapSlices(300, 250)).toEqual([250, 50]);
    expect(sum(gapSlices(300, 250))).toBe(300);
    expect(gapSlices(100, 250)).toEqual([100]);
    expect(sum(gapSlices(100, 250))).toBe(100);
    expect(sum(gapSlices(1000, 250))).toBe(1000);
    expect(sum(gapSlices(999, 250))).toBe(999);
  });

  it("keeps each slice no longer than the slice length, and has none for no pause", () => {
    expect(gapSlices(1000, 250).every((part) => part > 0 && part <= 250)).toBe(true);
    expect(gapSlices(0, 250)).toEqual([]);
    expect(gapSlices(-10, 250)).toEqual([]);
  });
});
