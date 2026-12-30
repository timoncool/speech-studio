import { describe, expect, it, vi } from "vitest";
import { newStory, projectSpeakers, removeBlocks } from "../src/lib/blockEdits";
import { engineOf, fxOf, voiceOf } from "../src/lib/speech";
import { block, project, settings } from "./support/factories";

vi.mock("../src/lib/engines", () => ({ isCloudEngine: vi.fn() }));
vi.mock("../src/lib/api", () => ({ BASE: "" }));

describe("projectSpeakers", () => {
  it("leaves the narrator default to newStory when there are no roles", () => {
    const book = project([], { chapters: [] });
    expect(projectSpeakers(null)).toEqual([]);
    expect(projectSpeakers(book)).toEqual([]);
    let id = 0;
    const story = newStory(book, "Рассказчик", () => String(++id));
    expect(story.chapters[0].blocks.map(line => line.speaker)).toEqual(["Рассказчик"]);
  });

  it("includes roles saved without any lines in an empty chapter", () => {
    const book = project([], { cast: { Лия: "Solo" }, characters: { Анна: {}, Борис: {} } });
    expect(projectSpeakers(book)).toEqual(["Лия", "Анна", "Борис"]);
  });

  it("keeps exact names in first appearance order across chapters and saved settings", () => {
    const book = project([], {
      chapters: [
        { id: "first", title: "", blocks: [block("a", "one", [], { speaker: "Ян" }), block("b", "", [], { speaker: " " })] },
        { id: "second", title: "", blocks: [block("c", "two"), block("d", "three", [], { speaker: "Ян" })] },
      ],
      cast: { Анна: "Solo", Лия: "A", "": "B" },
      cast_engines: { Лия: "higgs", Борис: "higgs" },
      cast_params: { Вера: settings().params },
      cast_fx: { Глеб: "radio", Ян: "phone" },
      characters: { " Дина ": {}, анна: {}, "  ": {}, Вера: {} },
    });
    const original = structuredClone(book);
    const expected = ["Ян", "Анна", "Лия", "Борис", "Вера", "Глеб", " Дина ", "анна"];
    expect(projectSpeakers(book)).toEqual(expected);
    let id = 0;
    const story = newStory(book, "Рассказчик", () => String(++id));
    expect(story.chapters[0].blocks.map(line => line.speaker)).toEqual(expected);
    expect(book).toEqual(original);
  });

  it("retains a configured role after its last line is removed", () => {
    const params = { ...settings().params, seed: 123 };
    const book = project([block("a", "one"), block("b", "two", [], { speaker: "Лия" })], {
      cast: { Анна: "Solo" }, cast_engines: { Анна: "fish" },
      cast_params: { Анна: params }, cast_fx: { Анна: "phone" },
    });
    expect(removeBlocks(book, ["a"])).toBe(1);
    expect(projectSpeakers(book)).toEqual(["Лия", "Анна"]);
    let id = 0;
    const story = newStory(book, "Рассказчик", () => String(++id));
    const line = story.chapters[0].blocks[1];
    expect(line.speaker).toBe("Анна");
    expect(voiceOf(story, line)).toBe("Solo");
    expect(engineOf(story, line)).toBe("fish");
    expect(story.cast_params?.[line.speaker]).toEqual(params);
    expect(fxOf(story, line)).toBe("phone");
  });
});
