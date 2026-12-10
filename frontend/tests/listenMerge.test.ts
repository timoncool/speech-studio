import { describe, expect, it } from "vitest";
import { mergeListenRead, type ListenLine, type ListenProject } from "../src/lib/listen";

const line = (id: string, words: [string, number, number][], extra: Partial<ListenLine> = {}): ListenLine => ({
  id, start: words[0][1], end: words[words.length - 1][2], speaker: "0", text: words.map((w) => w[0]).join(" "),
  words: words.map(([text, start, end]) => ({ text, start, end, cut: false })), approx: false, flag: null, evidence: null, hidden: false, ...extra,
});

const project = (recognition: number, lines: ListenLine[], name = "Запись"): ListenProject => ({
  kind: "listening", version: 1, name, created: 0, source: "source.wav", origin: "mic", duration: 4,
  settings: {} as ListenProject["settings"], speakers: { "0": "Один" }, lines, fixes: [], reference: "", made: null, recognition,
});

describe("a read of a recognised recording merged into local edits", () => {
  it("merges a local word cut with a server change of the same recognition", () => {
    const before = project(1, [line("l0", [["Hello", 0, 0.5], ["there", 0.6, 1.0]])]);
    const cur = structuredClone(before);
    cur.lines[0].words[1].cut = true;
    const read = project(1, [line("l0", [["Hello", 0, 0.5], ["there", 0.6, 1.0]])], "Запись, переименованная");
    const merged = mergeListenRead(before, cur, read, "changed");
    expect(merged.conflict).toBeUndefined();
    expect(merged.project.name).toBe("Запись, переименованная");
    expect(merged.project.lines[0].words[1].cut).toBe(true);
  });

  it("keeps the local edits and raises a conflict when the recording was recognised again", () => {
    const before = project(1, [line("l0", [["Hello", 0, 0.5], ["there", 0.6, 1.0]])]);
    const cur = structuredClone(before);
    cur.lines[0].words[1].cut = true;
    // a new recognition assigns `l0` afresh: its text and times are other words under the same id
    const read = project(2, [line("l0", [["Goodbye", 0, 0.7], ["everyone", 0.8, 1.4]])]);
    const merged = mergeListenRead(before, cur, read, "changed");
    expect(merged.conflict).toBe("changed");
    expect(merged.project.recognition).toBe(1);
    expect(merged.project.lines[0].text).toBe("Hello there");
    expect(merged.project.lines[0].words[1].cut).toBe(true);
  });


  it("keeps the local edits and raises a conflict when a split changed the line layout in the same recognition", () => {
    const before = project(1, [line("l0", [["Hello", 0, 0.5], ["there", 0.6, 1.0]])]);
    const cur = structuredClone(before);
    cur.lines[0].words[1].cut = true;
    // another window split l0 into two lines of the same recognition: the ids no longer name the same spans
    const read = project(1, [line("l0", [["Hello", 0, 0.5]]), line("l0a", [["there", 0.6, 1.0]])]);
    const merged = mergeListenRead(before, cur, read, "changed");
    expect(merged.conflict).toBe("changed");
    expect(merged.project.lines).toHaveLength(1);
    expect(merged.project.lines[0].words[1].cut).toBe(true);
  });


  it("keeps a local split when only metadata changed on the server", () => {
    const before = project(1, [line("l0", [["Hello", 0, 0.5], ["there", 0.6, 1.0]])], "Запись");
    const cur = structuredClone(before);
    cur.lines = [line("l0", [["Hello", 0, 0.5]]), line("l0a", [["there", 0.6, 1.0]])];
    const read = project(1, [line("l0", [["Hello", 0, 0.5], ["there", 0.6, 1.0]])], "Чужое имя");
    const merged = mergeListenRead(before, cur, read, "changed");
    expect(merged.conflict).toBeUndefined();
    expect(merged.project.lines.map((l) => l.id)).toEqual(["l0", "l0a"]);
    expect(merged.project.name).toBe("Чужое имя");
  });

  it("raises a conflict when the server retexted a line while a word was cut locally", () => {
    const before = project(1, [line("l0", [["Hello", 0, 0.5], ["there", 0.6, 1.0]])]);
    const cur = structuredClone(before);
    cur.lines[0].words[1].cut = true;
    const read = project(1, [line("l0", [["Hello", 0, 0.5], ["everyone", 0.6, 1.2]])]);
    const merged = mergeListenRead(before, cur, read, "changed");
    expect(merged.conflict).toBe("changed");
    expect(merged.project.lines[0].words[1].cut).toBe(true);
    expect(merged.project.lines[0].words[1].text).toBe("there");
  });
  it("keeps a local rename when a new recognition is accepted", () => {
    const before = project(1, [line("l0", [["Hello", 0, 0.5]])], "Запись");
    const cur = { ...structuredClone(before), name: "Новая запись" };
    const read = project(2, [line("l0", [["Goodbye", 0, 0.7]])], "Запись");
    const merged = mergeListenRead(before, cur, read, "changed");
    expect(merged.conflict).toBeUndefined();
    expect(merged.project.recognition).toBe(2);
    expect(merged.project.name).toBe("Новая запись");
    expect(merged.project.lines[0].text).toBe("Goodbye");
  });
  it("takes a new recognition as it is when nothing was edited locally", () => {
    const before = project(1, [line("l0", [["Hello", 0, 0.5]])]);
    const read = project(2, [line("l0", [["Goodbye", 0, 0.7]])]);
    const merged = mergeListenRead(before, before, read, "changed");
    expect(merged.conflict).toBeUndefined();
    expect(merged.project.recognition).toBe(2);
    expect(merged.project.lines[0].text).toBe("Goodbye");
  });
});


