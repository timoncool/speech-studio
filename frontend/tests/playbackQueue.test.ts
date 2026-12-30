import { describe, expect, it } from "vitest";
import { dropSkipped, pauseRemaining, playbackModel, queueMove, runCovers, skipTarget } from "../src/lib/playbackQueue";
import type { Block, BlockState } from "../src/lib/speech";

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

describe("the playback session's own model", () => {
  it("skips within the autoplay snapshot's order, not the editor's", () => {
    // The run's snapshot holds b and c while the editor still lists a before b: Next/Previous must stay inside the run,
    // not walk into a block the run's queue does not cover.
    const snapshotOrder = ["b", "c"];
    const editorOrder = ["a", "b", "c"];
    expect(skipTarget(snapshotOrder, "b", 1)).toBe("c");
    expect(skipTarget(snapshotOrder, "b", -1)).toBeNull();
    expect(skipTarget(editorOrder, "b", -1)).toBe("a");
  });

  it("lands at the ends of the order when nothing sounds or the step leaves it", () => {
    expect(skipTarget(["a", "b"], null, 1)).toBe("a");
    expect(skipTarget(["a", "b"], null, -1)).toBe("b");
    expect(skipTarget(["a", "b"], "a", -1)).toBeNull();
    expect(skipTarget([], "a", 1)).toBeNull();
  });

  it("hands the model back to the editor when the run ends", () => {
    const snapshot = { status: { b: { state: "ready" } } };
    const editor = { status: {} };
    expect(playbackModel(snapshot, editor)).toBe(snapshot);
    expect(playbackModel(null, editor)).toBe(editor);
    expect(playbackModel(null, null)).toBeNull();
  });
});

const at = (id: string, review: Block["review"] = ""): Pick<Block, "id" | "review"> => ({ id, review });

describe("which blocks a voicing run covers", () => {
  it("requires both the explicit selection and the suffix", () => {
    const run = { ids: ["a", "b"], suffix: ["b", "c"], forced: true };
    expect(runCovers(run, at("a"), pending)).toBe(false);
    expect(runCovers(run, at("b"), pending)).toBe(true);
    expect(runCovers(run, at("c"), pending)).toBe(false);
  });

  it("only overrides active approval for an explicitly forced local take", () => {
    const approved = at("a", "approved");
    expect(runCovers({ ids: ["a"] }, approved, ready, "higgs")).toBe(false);
    expect(runCovers({ ids: ["a"], forced: true }, approved, ready, "google")).toBe(false);
    expect(runCovers({ ids: ["a"], forced: true }, approved, ready, "higgs")).toBe(true);
  });

  it("covers every ready block a forced whole-project run re-voices", () => {
    // "Voice all again" re-voices ready blocks: the ready block being voiced must show the stop action, so it is part of
    // the run.
    expect(runCovers({ ids: null, forced: true }, at("b"), ready)).toBe(true);
    expect(runCovers({ ids: null, forced: true }, at("b"), pending)).toBe(true);
    expect(runCovers({ ids: null, forced: true }, at("b"), "skipped")).toBe(false);
  });

  it("leaves approved blocks out of a forced whole-project run", () => {
    // The backend protects an approved take: the job does not voice that block, so its row must not offer the stop action
    // for a run that will never touch it. An approval before voicing (pending block) does not stop the forced run.
    expect(runCovers({ ids: null, forced: true }, at("b", "approved"), ready)).toBe(false);
    expect(runCovers({ ids: null, forced: true }, at("b", "approved"), pending)).toBe(true);
    expect(runCovers({ ids: null, suffix: ["b"], forced: true }, at("b", "approved"), ready)).toBe(false);
    // An explicit selection is the window's own choice and stays in the run.
    expect(runCovers({ ids: ["b"], forced: true }, at("b", "approved"), ready)).toBe(true);
  });

  it("covers only the blocks still to voice when a whole-project run is not forced", () => {
    expect(runCovers({ ids: null }, at("b"), ready)).toBe(false);
    expect(runCovers({ ids: null }, at("b"), pending)).toBe(true);
    expect(runCovers({ ids: null }, at("b"), "stale")).toBe(true);
    expect(runCovers({ ids: null }, at("b"), "failed")).toBe(true);
    expect(runCovers({ ids: null }, at("b"), "skipped")).toBe(false);
  });

  it("covers only the requested suffix of a Listen-from-here run", () => {
    // The backend's wanted() starts a from-run at its boundary: earlier blocks are not part of it, and only unvoiced
    // blocks of the suffix are voiced unless the run is forced.
    const suffix = ["b", "c"];
    expect(runCovers({ ids: null, suffix }, at("b"), pending)).toBe(true);
    expect(runCovers({ ids: null, suffix }, at("b"), ready)).toBe(false);
    expect(runCovers({ ids: null, suffix }, at("a"), pending)).toBe(false);
    expect(runCovers({ ids: null, suffix, forced: true }, at("b"), ready)).toBe(true);
  });

  it("covers the listed blocks for a scoped run, forced or not", () => {
    expect(runCovers({ ids: ["a", "b"], forced: true }, at("b"), ready)).toBe(true);
    expect(runCovers({ ids: ["a", "b"] }, at("b"), ready)).toBe(true);
    expect(runCovers({ ids: ["a"], forced: true }, at("b"), ready)).toBe(false);
  });
});
