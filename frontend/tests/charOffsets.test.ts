import "./support/initialLanguage";
import { describe, expect, it } from "vitest";
import { charOffset, sourceOffsets, spliceChars } from "../src/lib/speech";

describe("char ranges in the server's units", () => {
  it("counts code points where a textarea counts UTF-16 units", () => {
    const text = "😀 привет";
    expect(charOffset(text, 0)).toBe(0);
    expect(charOffset(text, 2)).toBe(1);
    expect(charOffset(text, 3)).toBe(2);
    expect(text.slice(0, 3)).toBe("😀 ");
    expect(spliceChars(text, 2, 8, "мир")).toBe("😀 мир");
  });

  it("maps a textarea selection back to a block's Windows line endings", () => {
    const source = "Hi.\r\nThe cat sleeps.";
    const value = "Hi.\nThe cat sleeps.";
    const at = value.indexOf("cat");
    expect(sourceOffsets(source, value, at, at + 3)).toEqual([9, 12]);
    expect(source.slice(...sourceOffsets(source, value, at, at + 3))).toBe("cat");
    // a lone CR is one LF in the textarea too
    expect(sourceOffsets("Hi.\rThe cat", "Hi.\nThe cat", 8, 11)).toEqual([8, 11]);
    // an astral character keeps its two UTF-16 units in the source
    expect(sourceOffsets("😀 cat", "😀 cat", 3, 6)).toEqual([3, 6]);
  });
});
