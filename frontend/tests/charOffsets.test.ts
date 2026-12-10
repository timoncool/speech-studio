import { describe, expect, it } from "vitest";
import { charOffset, spliceChars } from "../src/lib/speech";

describe("char ranges in the server's units", () => {
  it("counts code points where a textarea counts UTF-16 units", () => {
    const text = "😀 привет";
    expect(charOffset(text, 0)).toBe(0);
    expect(charOffset(text, 2)).toBe(1);
    expect(charOffset(text, 3)).toBe(2);
    expect(text.slice(0, 3)).toBe("😀 ");
    expect(spliceChars(text, 2, 8, "мир")).toBe("😀 мир");
  });
});
