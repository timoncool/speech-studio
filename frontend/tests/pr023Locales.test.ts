import type { ParseKeys, TypeOptions } from "i18next";
import { describe, expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr023";
import type {} from "../src/locales/additions/pr024";
import { bundles, LANGS, type LocaleAdditions } from "../src/locales/additions";
import pr023 from "../src/locales/additions/pr023.json";
import pr024 from "../src/locales/additions/pr024.json";

const languages = ["en", "ru", "zh", "es", "pt", "fr", "tr"] as const;
const paths = {
  pr023: ["speech.spellNumerals", "speech.spellNumeralsDone", "speech.spellNumeralsNone"],
  pr024: ["speech.textReplaceName", "speech.textReplaceFiles", "speech.timedSplitSkipped"],
} as const;
type Path = (typeof paths)[keyof typeof paths][number];
const originals = { pr023, pr024 };

function validate(packs: typeof originals) {
  const messages: { lang: (typeof languages)[number]; path: Path; value: string; needsNumber: boolean }[] = [];
  for (const name of ["pr023", "pr024"] as const) {
    expect(Object.keys(packs[name]).sort(), name).toEqual([...languages].sort());
    for (const lang of languages) {
      const tree = packs[name][lang];
      expect(Object.keys(tree), `${name}:${lang}`).toEqual(["speech"]);
      const values = new Map(
        Object.entries(tree.speech).map(([field, value]) => [`speech.${field}`, value] as const),
      );
      for (const path of paths[name]) {
        const label = `${name}:${lang}:${path}`;
        const value = values.get(path);
        const field = path.slice("speech.".length);
        if (typeof value !== "string" || !value.trim() || value.trim() === path || value.trim() === field) {
          throw new Error(`${label}: missing or invalid translation`);
        }
        const needsNumber = path === "speech.spellNumeralsDone" || path === "speech.timedSplitSkipped";
        expect(value, label).toMatch(needsNumber ? /^[^{}]*\{\{n\}\}[^{}]*$/ : /^[^{}]*$/);
        messages.push({ lang, path, value, needsNumber });
      }
      expect([...values.keys()].sort(), `${name}:${lang}`).toEqual([...paths[name]].sort());
    }
  }
  return messages;
}

describe("speech locale additions for numerals and text replacement", () => {
  it("registers both packs with strict translation keys", () => {
    expectTypeOf<LocaleAdditions["pr023"]>().toEqualTypeOf<typeof pr023.en>();
    expectTypeOf<LocaleAdditions["pr024"]>().toEqualTypeOf<typeof pr024.en>();
    expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
    expectTypeOf<Path>().toExtend<ParseKeys>();
    expectTypeOf<"speech.unknownNumeralsKey">().not.toExtend<ParseKeys>();
    expect(LANGS).toEqual(languages);
  });

  it("resolves every message from its own assembled resource without fallback", async () => {
    const messages = validate(originals);
    expect(messages).toHaveLength(42);
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
    try {
      const { default: i18n } = await import("../src/lib/i18n");
      for (const { lang, path, value, needsNumber } of messages) {
        expect(bundles[lang]).toHaveProperty(path, value);
        expect(i18n.getResource(lang, "t", path), `${lang}:${path}`).toBe(value);
        const t = i18n.getFixedT(lang);
        for (const n of needsNumber ? [0, 37] : [undefined]) {
          const result = t(path, { returnDetails: true, n });
          expect(result.usedLng).toBe(lang);
          expect(result.usedNS).toBe("t");
          expect(result.res).toBe(n === undefined ? value : value.replace("{{n}}", String(n)));
          expect(result.res).not.toMatch(/[{}]/);
        }
      }
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("rejects a required key missing from every language", () => {
    const copy = structuredClone(originals);
    for (const lang of languages) Reflect.deleteProperty(copy.pr023[lang].speech, "spellNumeralsNone");
    expect(() => validate(copy)).toThrow("pr023:en:speech.spellNumeralsNone");
  });

  it("rejects a missing local key even when English has it", () => {
    const copy = structuredClone(originals);
    Reflect.deleteProperty(copy.pr024.fr.speech, "textReplaceFiles");
    expect(() => validate(copy)).toThrow("pr024:fr:speech.textReplaceFiles");
  });

  it.each(["{{count}}", "{{n}}{{n}}", "{{n}", "{n}}", "{{n}} {{extra}}"])(
    "rejects the same invalid interpolation in all languages: %s",
    (replacement) => {
      const copy = structuredClone(originals);
      for (const lang of languages) {
        const speech = copy.pr023[lang].speech;
        speech.spellNumeralsDone = speech.spellNumeralsDone.replace("{{n}}", replacement);
      }
      expect(() => validate(copy)).toThrow("pr023:en:speech.spellNumeralsDone");
    },
  );

  it("rejects an extra variable in a label with no arguments", () => {
    const copy = structuredClone(originals);
    for (const lang of languages) copy.pr024[lang].speech.textReplaceName += " {{extra}}";
    expect(() => validate(copy)).toThrow("pr024:en:speech.textReplaceName");
  });
});
