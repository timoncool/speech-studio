import { describe, expect, it } from "vitest";
import { runCovers } from "../src/lib/synthRun";
import type { Block, BlockState } from "../src/lib/speech";

const ready: BlockState = "ready";
const pending: BlockState = "pending";
const at = (id: string, review: Block["review"] = ""): Pick<Block, "id" | "review"> => ({ id, review });

describe("which blocks a voicing run covers", () => {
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
