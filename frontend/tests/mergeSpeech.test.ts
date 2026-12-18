import { describe, expect, it } from "vitest";
import { mergeSpeechRead, type Block, type SpeechProject, type Take } from "../src/lib/speech";

const take = (n: number, key: string): Take => ({ n, file: `${key}.flac`, duration: 1, seed: 0, temperature: 0, key, created: 0, source: "synth", synth_secs: 0, retried: [], qc: null, cost: null, estimate: null, text: "", direction: "", fit_stretch: 1, fit_lead: 0, fit_over: false });
const block = (id: string, takes: Take[], active: number | null, review: Block["review"] = ""): Block => ({ id, speaker: "0", voice: null, text: "Привет.", direction: "", pause_ms: null, hidden: false, takes, active, pinned: null, error: null, note: "", marker: "", start: null, end: null, review });
const project = (blocks: Block[]): SpeechProject => ({ kind: "speech", version: 1, name: "Книга", created: 0, settings: {} as SpeechProject["settings"], cast: {}, chapters: [{ id: "c1", title: "", blocks }], dictionary: [] });

describe("a speech read merged into the edited project", () => {
  it("does not attach an approval to another active take", () => {
    const before = project([block("b1", [take(1, "one"), take(2, "two")], 1, "approved")]);
    const cur = structuredClone(before);
    // the studio takes a new take and makes it active: different audio under the same block
    const read = project([block("b1", [take(1, "one"), take(2, "two"), take(3, "three")], 2, "")]);
    const merged = mergeSpeechRead(before, cur, read);
    expect(merged.chapters[0].blocks[0].active).toBe(2);
    expect(merged.chapters[0].blocks[0].review).toBe("");
  });


  it("does not transfer an approval to a retake that shares the synthesis key", () => {
    const before = project([block("b1", [take(1, "same"), take(2, "same")], 1, "approved")]);
    const cur = structuredClone(before);
    const read = project([block("b1", [take(1, "same"), take(2, "same"), take(3, "same")], 2, "")]);
    const merged = mergeSpeechRead(before, cur, read);
    expect(merged.chapters[0].blocks[0].active).toBe(2);
    expect(merged.chapters[0].blocks[0].review).toBe("");
  });

  it("clears approval when another window changes the approved take's cut", () => {
    const before = project([block("b1", [take(1, "one")], 1, "approved")]);
    const cur = structuredClone(before);
    const read = structuredClone(before);
    read.chapters[0].blocks[0].takes[0].cut = [0.2, 0.8];
    read.chapters[0].blocks[0].review = "";

    const merged = mergeSpeechRead(before, cur, read);
    expect(merged.chapters[0].blocks[0].takes[0].cut).toEqual([0.2, 0.8]);
    expect(merged.chapters[0].blocks[0].review).toBe("");
  });

  it("keeps a server approval when the local edit did not change the review", () => {
    const beforeBlock = block("b1", [take(1, "one"), take(2, "two")], 1, "approved");
    beforeBlock.approved_take = 1;
    const before = project([beforeBlock]);
    const cur = structuredClone(before);
    cur.chapters[0].blocks[0].note = "Local note";
    const read = structuredClone(before);
    read.chapters[0].blocks[0].approved_take = 2;

    const merged = mergeSpeechRead(before, cur, read);
    expect(merged.chapters[0].blocks[0].note).toBe("Local note");
    expect(merged.chapters[0].blocks[0].approved_take).toBe(2);
    expect(merged.chapters[0].blocks[0].review).toBe("approved");
  });

  it("does not leave a selection pointing at a take the server removed", () => {
    const before = project([block("b1", [take(1, "one")], 1)]);
    const cur = structuredClone(before);
    const read = project([block("b1", [], null)]);
    const merged = mergeSpeechRead(before, cur, read);
    expect(merged.chapters[0].blocks[0].takes).toHaveLength(0);
    expect(merged.chapters[0].blocks[0].active).toBeNull();
  });
});
