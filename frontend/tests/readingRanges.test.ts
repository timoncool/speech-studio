import "./support/initialLanguage";
import { describe, expect, it } from "vitest";
import { editTextareaSource, textareaSourceRange, textareaText } from "../src/lib/textareaSource";
import { fromSelection, toSelection, type Focus } from "../src/lib/performance/ranges";
import { insertReadingRange, readingSelection } from "../src/lib/performance/readingRanges";

const emoji = "\u{1f600}";

describe("textarea UTF-16 positions in the literal source", () => {
  it("aligns surviving lines when pending edits add or delete interior lines", () => {
    expect(editTextareaSource("cat\r\ndog", "car\ncat\nDog")).toBe("car\ncat\r\nDog");
    expect(editTextareaSource("cat\r\ndog", "Cat\nnew\ndog")).toBe("Cat\r\nnew\ndog");
    expect(editTextareaSource("a\r\nb\rc", "A\nnew\nb\nC")).toBe("A\r\nnew\nb\rC");
    expect(editTextareaSource("a\r\nold\nb\rc", "A\nb\nC")).toBe("A\r\nb\rC");
  });
  it("anchors inserted and removed identical lines to the input caret", () => {
    const text = "кот\r\nкот\rend";
    expect(editTextareaSource(text, "кот\nend", 0)).toBe("кот\rend");
    expect(editTextareaSource(text, "кот\nend", 4)).toBe("кот\r\nend");
    expect(editTextareaSource(text, "кот\nкот\nкот\nend", 4)).toBe("кот\n" + text);
  });
  it("keeps literal breaks around edited pairs and distinct breaks after deletion", () => {
    expect(editTextareaSource("a\r\n😀\rb", "a\n😁\nb")).toBe("a\r\n😁\rb");
    expect(textareaText(editTextareaSource("a\rx\nb", "a\n\nb"))).toBe("a\n\nb");
  });

  it("normalizes only CRLF and lone CR, keeping adjacent line breaks distinct", () => {
    const text = "a\r\r\n\n\rb";
    const value = "a\n\n\n\nb";
    expect(textareaText(text)).toBe(value);
    expect(textareaText(" e\u0301\u2028\t ")).toBe(" e\u0301\u2028\t ");
    const carets = [0, 1, 2, 4, 5, 6, 7];
    carets.forEach((source, at) => {
      expect(textareaSourceRange(text, value, at, at)).toEqual([source, source]);
    });
    expect(textareaSourceRange("", "", 0, 0)).toEqual([0, 0]);
    expect(readingSelection(text, value, 1, 2)).toEqual({ from: 1, to: 2, expected: "\r" });
    expect(readingSelection(text, value, 2, 3)).toEqual({ from: 2, to: 4, expected: "\r\n" });
    expect(readingSelection(text, value, 1, 5)).toEqual({ from: 1, to: 6, expected: "\r\r\n\n\r" });
  });

  it("keeps carets on both sides of a surrogate pair but never rounds inside it", () => {
    const text = "\r\n" + emoji;
    const value = "\n" + emoji;
    expect(textareaSourceRange(text, value, 1, 1)).toEqual([2, 2]);
    expect(textareaSourceRange(text, value, 3, 3)).toEqual([4, 4]);
    expect(() => textareaSourceRange(text, value, 2, 2)).toThrow(new RangeError("ambiguous_range"));
    expect(() => readingSelection(text, value, 1, 2)).toThrow(new RangeError("ambiguous_range"));
  });

  it("rejects stale values even when the selected substring still matches", () => {
    expect(() => readingSelection("A\r\ncat", "B\ncat", 2, 5)).toThrow(new RangeError("stale_source"));
    expect(() => textareaSourceRange("A\r\ncat", "A\r\ncat", 0, 0)).toThrow(new RangeError("stale_source"));
  });
});

describe("reading focus in server scalar offsets", () => {
  it("round trips Russian and Chinese after an astral character and CRLF", () => {
    const text = emoji + "\r\nПривет 中文";
    const value = emoji + "\nПривет 中文";
    const russian = readingSelection(text, value, 3, 9);
    const chinese = readingSelection(text, value, 10, 12);
    expect(russian).toEqual({ from: 3, to: 9, expected: "Привет" });
    expect(chinese).toEqual({ from: 10, to: 12, expected: "中文" });
    expect(toSelection(text, russian)).toEqual([4, 10]);
    expect(toSelection(text, chinese)).toEqual([11, 13]);
    const prefix = readingSelection(text, value, 0, 3);
    expect(prefix).toEqual({ from: 0, to: 3, expected: emoji + "\r\n" });
    expect(toSelection(text, prefix)).toEqual([0, 4]);
  });

  it("anchors the second occurrence without searching or normalizing expected", () => {
    const second = readingSelection("кот кот", "кот кот", 4, 7);
    expect(second).toEqual({ from: 4, to: 7, expected: "кот" });
    expect(toSelection("кот кот", second)).toEqual([4, 7]);
    expect(() => toSelection("кот дом", second)).toThrow(new RangeError("stale_source"));
    expect(() => toSelection("é", { from: 0, to: 1, expected: "e\u0301" })).toThrow(new RangeError("stale_source"));
  });

  it.each([["а", "\u0301"], ["\r", "\n"], ["\u{1f469}", "\u200d\u{1f4bb}"], ["\u{1f469}\u200d", "\u{1f4bb}"]])(
    "rejects either edge inside the grapheme %s%s", (left, right) => {
      const text = left + right;
      const split = Array.from(left).length;
      const length = Array.from(text).length;
      const error = new RangeError("ambiguous_range");
      expect(() => fromSelection(text, 0, left.length)).toThrow(error);
      expect(() => fromSelection(text, left.length, text.length)).toThrow(error);
      expect(() => toSelection(text, { from: 0, to: split, expected: left })).toThrow(error);
      expect(() => toSelection(text, { from: split, to: length, expected: right })).toThrow(error);
      expect(toSelection(text, fromSelection(text, 0, text.length))).toEqual([0, text.length]);
    },
  );

  it("rejects split UTF-16 pairs and malformed scalars, including outside the selection", () => {
    expect(() => fromSelection(emoji, 0, 1)).toThrow(new RangeError("ambiguous_range"));
    expect(() => fromSelection(emoji, 1, 2)).toThrow(new RangeError("ambiguous_range"));
    for (const lone of ["\ud800", "\udc00"]) {
      const error = new RangeError("invalid_scalar");
      expect(() => fromSelection(lone, 0, 1)).toThrow(error);
      expect(() => readingSelection(lone, lone, 0, 1)).toThrow(error);
      expect(() => toSelection("a" + lone, { from: 0, to: 1, expected: "a" })).toThrow(error);
      expect(() => toSelection("a", { from: 0, to: 1, expected: lone })).toThrow(error);
    }
  });

  it.each([[-1, 1], [2, 1], [0, 4], [0.5, 1], [0, 1.5], [NaN, 1], [0, NaN], [0, Infinity], [-Infinity, 1]])(
    "refuses invalid offsets %s..%s instead of clamping", (start, end) => {
      const error = new RangeError("invalid_range");
      expect(() => textareaSourceRange("abc", "abc", start, end)).toThrow(error);
      expect(() => fromSelection("abc", start, end)).toThrow(error);
      expect(() => toSelection("abc", { from: start, to: end, expected: "a" })).toThrow(error);
    },
  );

  it("requires a nonempty focus and bounds server offsets by scalar count", () => {
    const error = new RangeError("invalid_range");
    expect(() => readingSelection("a", "a", 1, 1)).toThrow(error);
    expect(() => toSelection("a", { from: 0, to: 0, expected: "" })).toThrow(error);
    expect(() => toSelection(emoji, { from: 0, to: 2, expected: emoji })).toThrow(error);
  });
});

describe("inserting readings", () => {
  const text = "abcdef";
  const left = Object.freeze({ ...fromSelection(text, 0, 2), ipa: "ab" });
  const right = Object.freeze({ ...fromSelection(text, 4, 6), ipa: "ef" });
  const saved: readonly (Focus & { ipa: string })[] = Object.freeze([right, left]);

  it("sorts a new array, preserving adjacent readings and their IPA", () => {
    const middle = Object.freeze({ ...fromSelection(text, 2, 4), ipa: "kd" });
    const result = insertReadingRange(text, saved, middle);
    expect(result).toEqual([left, middle, right]);
    expect(result.map((reading) => reading.ipa)).toEqual(["ab", "kd", "ef"]);
    expect(saved).toEqual([right, left]);
  });

  it("rejects partial, enclosing, nested and duplicate overlaps", () => {
    for (const [start, end] of [[1, 3], [3, 5], [0, 6], [4, 5], [0, 2]]) {
      const next = { ...fromSelection(text, start, end), ipa: "a" };
      expect(() => insertReadingRange(text, saved, next)).toThrow(new RangeError("overlap"));
    }
  });

  it("checks both the saved and the incoming anchors", () => {
    const stale = { from: 2, to: 4, expected: "ab", ipa: "ab" };
    expect(() => insertReadingRange(text, saved, stale)).toThrow(new RangeError("stale_source"));
    expect(() => insertReadingRange(text, [stale], left)).toThrow(new RangeError("stale_source"));
  });
});
