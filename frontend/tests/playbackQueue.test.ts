import { describe, expect, it } from "vitest";
import { audibleHead, dropSkipped, pauseRemaining, queueMove } from "../src/lib/playbackQueue";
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

  it("measures the pause to the head the queue will play or wait for, not to a later ready block", () => {
    // The queue waits for a head that is still being voiced, so the pause after the block that played belongs to that
    // head — a later ready block must not choose the pause by a different speaker.
    const skipped = (id: string) => id === "hidden" || id === "gone";
    expect(audibleHead(["hidden", "gone", "voicing", "ready"], skipped)).toBe("voicing");
    expect(audibleHead(["hidden", "gone"], skipped)).toBeNull();
    expect(audibleHead(["ready"], skipped)).toBe("ready");
  });
});

describe("what is left of a pause between two blocks", () => {
  it("takes the remainder from the time already waited, not from a slice counted before its timer ran", () => {
    // Regression: a 300 ms pause paused 50 ms in kept 50 ms (the first 250 ms slice was taken off at once), so the
    // resumed listen heard only 100 ms of the 300 ms the scale shows.
    expect(pauseRemaining(300, 1000, 1000)).toBe(300);
    expect(pauseRemaining(300, 1000, 1050)).toBe(250);
    expect(pauseRemaining(300, 1000, 1250)).toBe(50);
    expect(pauseRemaining(300, 1000, 1300)).toBe(0);
  });

  it("never owes silence after the pause has passed, and none for no pause", () => {
    expect(pauseRemaining(300, 1000, 5000)).toBe(0);
    expect(pauseRemaining(0, 1000, 1000)).toBe(0);
    expect(pauseRemaining(-100, 1000, 1000)).toBe(0);
    expect(pauseRemaining(100, 1000, 900)).toBe(100);
  });

  it("spends the pause at the speed the player runs at", () => {
    // A 2× listen hears the project's 300 ms of silence in 150 ms of real time, and a half-speed one in 600 ms.
    expect(pauseRemaining(300, 1000, 1100, 2)).toBe(100);
    expect(pauseRemaining(300, 1000, 1150, 2)).toBe(0);
    expect(pauseRemaining(300, 1000, 1100, 0.5)).toBe(250);
    expect(pauseRemaining(300, 1000, 1000, 0)).toBe(300);
  });
});
