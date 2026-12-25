import { describe, expect, it } from "vitest";
import { safeNumeralUpdates } from "../src/lib/numerals";

describe("safeNumeralUpdates", () => {
  it("skips blocks whose text, language, or engine changed after the request", () => {
    const requested = [
      { id: "text-changed", text: "90", lang: "en", engine: "higgs" },
      { id: "language-changed", text: "90", lang: "en", engine: "higgs" },
      { id: "engine-changed", text: "90", lang: "en", engine: "higgs" },
      { id: "still-current", text: "90", lang: "en", engine: "higgs" },
    ];
    const current = [
      { ...requested[0], text: "already edited" },
      { ...requested[1], lang: "fr" },
      { ...requested[2], engine: "drama3" },
      requested[3],
    ];

    expect(safeNumeralUpdates(current, requested, ["ninety", "quatre-vingt-dix", "ninety", "ninety"]))
      .toEqual([{ id: "still-current", text: "ninety" }]);
  });

  it("leaves unsupported and unchanged blocks alone while preserving request order", () => {
    const requested = [
      { id: "first", text: "1", lang: "en", engine: "higgs" },
      { id: "second", text: "2", lang: "en", engine: "higgs" },
      { id: "third", text: "3", lang: "ja", engine: "higgs" },
    ];
    expect(safeNumeralUpdates(requested, requested, ["one", "2", null])).toEqual([{ id: "first", text: "one" }]);
  });
});
