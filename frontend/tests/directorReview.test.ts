import { describe, expect, it } from "vitest";
import { comparisonPosition, type Comparison } from "../src/lib/directorReview";

const side = (playback_duration: number, anchor: number): Comparison["sides"][number] => ({
  take: 1, audio_url: "/audio.wav", duration: playback_duration, playback_duration, anchor, qc: null, reference: false,
});

describe("blind comparison playback", () => {
  it("keeps the same relative point when the sides have different anchors", () => {
    expect(comparisonPosition(side(5, 1), side(4, 0.5), 2.25)).toBe(1.75);
  });

  it("stops at the shorter side and bounds seeks before the anchor", () => {
    expect(comparisonPosition(side(5, 1), side(3, 0.5), 8)).toBe(3);
    expect(comparisonPosition(side(5, 1), side(3, 0.5), 0.2)).toBe(0);
  });
});
