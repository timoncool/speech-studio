import { describe, expect, it } from "vitest";
import { runCovers } from "../src/lib/synthRun";
import type { BlockState } from "../src/lib/speech";

const ready: BlockState = "ready";
const pending: BlockState = "pending";

describe("which blocks a voicing run covers", () => {
  it("covers every block a forced whole-project run asked for, ready ones included", () => {
    // "Voice all again" re-voices approved/ready blocks: the ready block being voiced must show the stop action, so it is
    // part of the run.
    expect(runCovers({ ids: null, forced: true }, "b", ready)).toBe(true);
    expect(runCovers({ ids: null, forced: true }, "b", pending)).toBe(true);
  });

  it("covers only the blocks still to voice when a whole-project run is not forced", () => {
    expect(runCovers({ ids: null }, "b", ready)).toBe(false);
    expect(runCovers({ ids: null }, "b", pending)).toBe(true);
    expect(runCovers({ ids: null }, "b", "stale")).toBe(true);
    expect(runCovers({ ids: null }, "b", "failed")).toBe(true);
    expect(runCovers({ ids: null }, "b", "skipped")).toBe(false);
  });

  it("covers only the requested suffix of a Listen-from-here run", () => {
    // The backend's wanted() starts a from-run at its boundary: earlier blocks are not part of it, and only unvoiced
    // blocks of the suffix are voiced unless the run is forced.
    const suffix = ["b", "c"];
    expect(runCovers({ ids: null, suffix }, "b", "pending")).toBe(true);
    expect(runCovers({ ids: null, suffix }, "b", ready)).toBe(false);
    expect(runCovers({ ids: null, suffix }, "a", pending)).toBe(false);
    expect(runCovers({ ids: null, suffix, forced: true }, "b", ready)).toBe(true);
  });

  it("covers the listed blocks for a scoped run, forced or not", () => {
    expect(runCovers({ ids: ["a", "b"], forced: true }, "b", ready)).toBe(true);
    expect(runCovers({ ids: ["a", "b"] }, "b", ready)).toBe(true);
    expect(runCovers({ ids: ["a"], forced: true }, "b", ready)).toBe(false);
  });
});
