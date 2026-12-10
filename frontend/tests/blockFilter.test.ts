import { describe, expect, it } from "vitest";
import { blockPasses, matchesReview, matchesStatus, visibleBlocks } from "../src/lib/blockFilter";
import type { Block } from "../src/lib/speech";

const block = (id: string, text: string, speaker = "Narrator", review?: "approved" | "fix"): Block => ({
  id, speaker, voice: null, text, direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null, error: null,
  note: "", marker: "", start: null, end: null, review,
});

describe("a long project's block filter", () => {
  it("shows the blocks that still need work", () => {
    expect(matchesStatus("pending", "problem")).toBe(true);
    expect(matchesStatus("stale", "problem")).toBe(true);
    expect(matchesStatus("failed", "problem")).toBe(true);
    expect(matchesStatus("ready", "problem")).toBe(false);
    expect(matchesStatus("skipped", "problem")).toBe(false);
    expect(matchesStatus("ready", "ready")).toBe(true);
    expect(matchesStatus("pending", "all")).toBe(true);
  });

  it("keeps the review filter apart from the state", () => {
    expect(matchesReview(undefined, "none")).toBe(true);
    expect(matchesReview("approved", "none")).toBe(false);
    expect(matchesReview("approved", "approved")).toBe(true);
    expect(matchesReview("fix", "approved")).toBe(false);
    expect(matchesReview(undefined, "all")).toBe(true);
  });

  it("searches the text and the speaker, and combines every condition", () => {
    const a = block("a", "Глава первая: утро", "Анна");
    const b = block("b", "Вечер", "Пётр", "approved");
    const states: Record<string, "pending" | "ready"> = { a: "pending", b: "ready" };
    const stateOf = (x: Block) => states[x.id] ?? "pending";
    expect(blockPasses(a, "pending", "problem", "all", "утро")).toBe(true);
    expect(blockPasses(a, "pending", "problem", "all", "анна")).toBe(true);
    expect(blockPasses(a, "pending", "problem", "all", "вечер")).toBe(false);
    expect(blockPasses(b, "ready", "ready", "approved", "")).toBe(true);
    expect(blockPasses(b, "ready", "problem", "approved", "")).toBe(false);
    expect(visibleBlocks([a, b], stateOf, "all", "all", "е").map((x) => x.id)).toEqual(["a", "b"]);
    expect(visibleBlocks([a, b], stateOf, "problem", "all", "").map((x) => x.id)).toEqual(["a"]);
  });

  it("keeps a row the reader is working in when the filter no longer takes it", () => {
    // b turned ready while it was being typed in: the filter drops it, the draft must keep its row mounted
    const a = block("a", "Утро");
    const b = block("b", "Вечер");
    const states: Record<string, "pending" | "ready"> = { a: "pending", b: "ready" };
    const stateOf = (x: Block) => states[x.id] ?? "pending";
    expect(visibleBlocks([a, b], stateOf, "ready", "all", "").map((x) => x.id)).toEqual(["b"]);
    expect(visibleBlocks([a, b], stateOf, "problem", "all", "", new Set(["b"])).map((x) => x.id)).toEqual(["a", "b"]);
    expect(visibleBlocks([a, b], stateOf, "problem", "all", "утро", new Set(["b"])).map((x) => x.id)).toEqual(["a", "b"]);
  });
});
