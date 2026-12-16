import { previousForMatch, type SpeechProject } from "../src/lib/speech";
import { describe, expect, it } from "vitest";
import { comparisonPosition, comparisonStart, type Comparison } from "../src/lib/directorReview";

const side = (playback_duration: number, anchor: number): Comparison["sides"][number] => ({
  take: 1, audio_url: "/audio.wav", duration: playback_duration, playback_duration, anchor, qc: null, reference: false,
});

describe("blind comparison playback", () => {
  it("starts at the shared lead-in so the first play includes the transition", () => {
    expect(comparisonStart([side(5, 2), side(4, 1.5)])).toBe(-1.5);
    expect(comparisonStart([])).toBe(0);
  });

  it("keeps the same relative point when the sides have different anchors", () => {
    expect(comparisonPosition(side(5, 1), side(4, 0.5), 2.25)).toBe(1.75);
  });

  it("stops at the shorter side and bounds seeks before the anchor", () => {
    expect(comparisonPosition(side(5, 1), side(3, 0.5), 8)).toBe(3);
    expect(comparisonPosition(side(5, 1), side(3, 0.5), 0.2)).toBe(0);
  });
});

describe("matching the previous recording", () => {
  const poem = () => ({
    settings: { lang: "ru", engine: "drama3", voice: "Reader", pause_same_ms: 120 },
    cast: {},
    chapters: [{ blocks: ["a", "b", "c"].map(id => ({
      id, speaker: "Reader", active: 2, takes: [{ n: 2, duration: 3, spoken: id, voice: "Reader", engine: "drama3" }],
    })) }],
  }) as unknown as SpeechProject;

  it("offers the immediate visible source without skipping an unvoiced block", () => {
    const p = poem();
    expect(previousForMatch(p, "a")).toBeUndefined();
    expect(previousForMatch(p, "c")).toEqual({ block: "b", take: 2, text: "b" });
    p.chapters[0].blocks[1].active = null;
    expect(previousForMatch(p, "c")).toBeUndefined();
    p.chapters[0].blocks[1].hidden = true;
    expect(previousForMatch(p, "c")?.block).toBe("a");
  });

  it("uses the director’s resolved languages and never matches two unknowns", () => {
    const p = poem();
    p.settings.lang = "auto";
    const [left, right] = p.chapters[0].blocks;
    left.text = "你好";
    right.text = "Hello";
    expect(previousForMatch(p, "b")).toBeUndefined();
    p.status = {
      a: { state: "ready", key: "1", review_lang: "zh" },
      b: { state: "ready", key: "2", review_lang: "en" },
    };
    expect(previousForMatch(p, "b")).toBeUndefined();
    right.lang = "zh";
    expect(previousForMatch(p, "b")?.block).toBe("a");
    right.lang = "auto";
    p.status.a.review_lang = p.status.b.review_lang = "auto";
    expect(previousForMatch(p, "b")).toBeUndefined();
  });

  it("follows a replacement voice only after the preceding take has been replaced", () => {
    const p = poem();
    const [left] = p.chapters[0].blocks;
    p.settings.voice = "New reader";
    expect(previousForMatch(p, "b")).toBeUndefined();
    left.takes.push({ ...left.takes[0], n: 3, voice: "New reader", spoken: "New line" });
    left.active = 3;
    expect(previousForMatch(p, "b")).toEqual({ block: "a", take: 3, text: "New line" });
    left.match_previous = true;
    expect(previousForMatch(p, "b")).toBeUndefined();
  });

  it("does not offer chained, cut or cross-speaker references", () => {
    const p = poem();
    const [left, right] = p.chapters[0].blocks;
    right.speaker = "Another";
    expect(previousForMatch(p, "b")).toBeUndefined();
    right.speaker = left.speaker;
    left.takes[0].cut = [0, 1];
    expect(previousForMatch(p, "b")).toBeUndefined();
    left.takes[0].cut = null;
    left.takes[0].alignment = { block: "prev", take: 1, rate: 1, fingerprint: "old" };
    expect(previousForMatch(p, "b")).toBeUndefined();
  });
});
