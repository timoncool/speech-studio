import { describe, expect, it } from "vitest";
import { playbackModel, skipTarget } from "../src/lib/playbackSession";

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
