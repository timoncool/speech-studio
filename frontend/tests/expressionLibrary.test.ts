import { expect, it } from "vitest";
import { expressions, leadingEmotion, filterExpressions, insertExpression, occurrences, changeOccurrence, expressionEdit } from "../src/lib/expressionLibrary";
import type { EngineCaps } from "../src/lib/speech";

const higgs = {
  id: "higgs", tag_format: "<|{category}:{value}|>", sentence_tags: ["emotion"], glued_tags: ["sfx"],
  tags: [["emotion", ["anger", "fear"]], ["sfx", ["laughter"]]],
} satisfies Pick<EngineCaps, "id" | "tag_format" | "sentence_tags" | "glued_tags" | "tags">;
const drama = {
  ...higgs, id: "drama3", tag_format: "[{value}]", sentence_tags: [],
  tags: [["emotion", ["fear"]], ["event", ["laugh"]], ["scope", ["whisper"]]],
} satisfies typeof higgs;

it("skips unsupported emotions in mixed selections and never strips another category", () => {
  expect(leadingEmotion(expressions(drama), "[laugh]Hi", "anger")).toBeNull();
  expect(leadingEmotion(expressions(drama), "[laugh]Hi", "fear")).toBe("[fear][laugh]Hi");
  expect(leadingEmotion(expressions(drama), "[laugh]Hi", "-")).toBeNull();
  expect(leadingEmotion(expressions(higgs), "<|emotion:fear|>Hi", "anger")).toBe("<|emotion:anger|>Hi");
  expect(leadingEmotion(expressions(higgs), "<|emotion:fear|>Hi", "-")).toBe("Hi");
});

it("offers no invented tags for an empty library or missing value format", () => {
  expect(expressions({ ...higgs, tags: [] })).toEqual([]);
  expect(expressions({ ...higgs, tag_format: "" })).toEqual([]);
});

it("filters by category, translated name, syntax and engine-specific favorites", () => {
  const tags = expressions(higgs);
  const label = (key: string) => key === "fear" ? "Страх" : key;
  const favorites = new Set([tags[1].key]);
  expect(filterExpressions(tags, "sfx", "", null, label)).toEqual([tags[2]]);
  expect(filterExpressions(tags, "", " СТРА ", null, label)).toEqual([tags[1]]);
  expect(filterExpressions(tags, "", "|emotion:a", null, label)).toEqual([tags[0]]);
  expect(filterExpressions(tags, "emotion", "", favorites, label)).toEqual([tags[1]]);
  expect(filterExpressions(expressions(drama), "", "", favorites, label)).toEqual([]);
});

it("wraps only paired selections and maps textarea offsets over CRLF and surrogate pairs", () => {
  const [, event, pair] = expressions(drama);
  const text = "A\r\n𐐀字";
  expect(insertExpression(text, 3, 5, pair, false)).toEqual({
    text: "A\r\n<whisper>𐐀字</whisper>", from: 12, to: 15,
  });
  expect(insertExpression(text, 2, 2, pair, false)).toBeNull();
  expect(insertExpression(text, 2, 5, event, false)?.text).toBe("A\r\n[laugh] 𐐀字");
  expect(insertExpression(text, 2, 5, event, true)?.text).toBe("[laugh] A\r\n𐐀字");
});

it("respects sentence and glued positions", () => {
  const [anger, , laugh] = expressions(higgs);
  expect(insertExpression("Hi! Bye", 6, 6, anger, false)?.text).toBe("Hi! <|emotion:anger|>Bye");
  expect(insertExpression("Hi! Ha", 4, 4, laugh, false)?.text).toBe("Hi! <|sfx:laughter|>Ha");
});

it("replaces and removes only the chosen adjacent occurrence without deleting its words", () => {
  const tags = expressions(drama);
  const text = "[fear][laugh]<whisper>字</whisper>[unknown]";
  const found = occurrences(text, tags);
  expect(found).toHaveLength(3);
  expect(changeOccurrence(text, found[1], tags[0]).text).toBe("[fear][fear]<whisper>字</whisper>[unknown]");
  expect(changeOccurrence(text, found[2], null).text).toBe("[fear][laugh]字[unknown]");
});

it("requests a separate writer step so undo restores the preceding typing burst", () => {
  const past: string[] = ["H"];
  let text = "Hello";
  expressionEdit<string>((change, from, separate) => {
    expect(from).toBeUndefined();
    if (separate) past.push(text);
    text = change(text);
  }, draft => leadingEmotion(expressions(drama), draft, "fear")!);
  expect(text).toBe("[fear]Hello");
  expect(past.pop()).toBe("Hello");
});
