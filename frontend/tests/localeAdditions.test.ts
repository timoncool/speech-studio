import { readdirSync } from "node:fs";
import { join } from "node:path";
import type { ParseKeys, TypeOptions } from "i18next";
import { describe, expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr065";
import type {} from "../src/locales/additions/pr080";
import { baseBundles, buildBundles, LANGS, type LocaleAdditions } from "../src/locales/additions";
import pr065 from "../src/locales/additions/pr065.json";
import pr080 from "../src/locales/additions/pr080.json";

const pack = (tree: object) => Object.fromEntries(LANGS.map((lang) => [lang, tree]));

describe("locale additions", () => {
  it("pairs each JSON file with a declaration of the same name", () => {
    const files = readdirSync(join(import.meta.dirname, "../src/locales/additions"));
    const names = (suffix: string) => files.filter((file) => file.endsWith(suffix)).map((file) => file.slice(0, -suffix.length)).sort();
    expect(names(".d.ts")).toEqual(names(".json"));
    expectTypeOf<LocaleAdditions["pr065"]>().toEqualTypeOf<typeof pr065.en>();
    expectTypeOf<LocaleAdditions["pr080"]>().toEqualTypeOf<typeof pr080.en>();
  });

  it("retains strict i18next keys for both the base and the additions", () => {
    expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
    expectTypeOf<"common.cancel" | "voices.cancel" | "voices.catalogChanged" | "voices.catalogPinned"
      | "hub.newsCheckbox" | "hub.saveFailed" | "hub.consentUnavailable">().toExtend<ParseKeys>();
    expectTypeOf<"voices.unknownCatalogKey">().not.toExtend<ParseKeys>();
  });

  it("translates the assembled resources through the app instance without network access", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
    try {
      const { default: i18n } = await import("../src/lib/i18n");
      for (const lng of LANGS) {
        const t = i18n.getFixedT(lng);
        expect(t("common.cancel")).toBe(baseBundles[lng].common.cancel);
        expect(t("voices.catalogChanged")).toBe(pr065[lng].voices.catalogChanged);
        expect(t("voices.catalogPinned")).toBe(pr065[lng].voices.catalogPinned);
        expect(t("hub.newsCheckbox")).toBe(pr080[lng].hub.newsCheckbox);
        expect(t("hub.saveFailed")).toBe(pr080[lng].hub.saveFailed);
        expect(t("hub.consentUnavailable")).toBe(pr080[lng].hub.consentUnavailable);
      }
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("merges siblings without mutating or sharing input branches or arrays", () => {
    const items = ["a"];
    const first = pack({ common: { extra: { a: "a" } }, items });
    const second = pack({ common: { extra: { b: "b" } } });
    const result = buildBundles(baseBundles, { first, second });
    expect(result.en.common).toEqual({ ...baseBundles.en.common, extra: { a: "a", b: "b" } });
    expect(baseBundles.en.common).not.toHaveProperty("extra");
    expect(first.en).toEqual({ common: { extra: { a: "a" } }, items });
    expect(second.en).toEqual({ common: { extra: { b: "b" } } });
    expect(result.en.common).not.toBe(baseBundles.en.common);
    expect(result.en.common).not.toBe(result.fr.common);
    expect(result.en.help).toHaveProperty("how", baseBundles.en.help.how);
    expect(result.en.items).not.toBe(items);
    expect(result.en.items).not.toBe(result.fr.items);
  });

  it.each([
    [{ common: { cancel: "x" } }, "common.cancel"],
    [{ common: { cancel: { more: "x" } } }, "common.cancel"],
    [{ common: "x" }, "common"],
    [{ help: { how: ["x"] } }, "help.how"],
    [{ help: { how: { more: "x" } } }, "help.how"],
  ] as const)("rejects base collisions: %s", (tree, path) => {
    expect(() => buildBundles(baseBundles, { bad: pack(tree) })).toThrow(`bad:en: conflict at ${path}`);
  });

  it("rejects overlapping additions", () => {
    expect(() => buildBundles(baseBundles, { first: pr065, second: pr065 }))
      .toThrow("second:en: conflict at voices.catalogChanged");
  });

  it.each(LANGS)("requires a branch for %s", (lang) => {
    const incomplete = pack({});
    delete incomplete[lang];
    expect(() => buildBundles(baseBundles, { bad: incomplete })).toThrow(`bad:${lang}: missing language at <root>`);
  });

  it("rejects unexpected languages", () => {
    expect(() => buildBundles(baseBundles, { bad: { ...pr065, de: {} } })).toThrow("bad:de: unexpected language at <root>");
  });

  it("checks staged Turkish translations without enabling a new interface language", () => {
    expect(buildBundles(baseBundles, { pr065 })).not.toHaveProperty("tr");
    expect(() => buildBundles(baseBundles, { bad: { ...pr065, tr: null } })).toThrow("bad:tr: expected object");
    const overlapping = { ...pr080, tr: pr065.tr };
    expect(() => buildBundles(baseBundles, { first: pr065, second: overlapping }))
      .toThrow("second:tr: conflict at voices.catalogChanged");
  });

  it.each(["__proto__", "prototype", "constructor", "", " ", "a.b"])("rejects unsafe segment '%s'", (key) => {
    const bad = { ...pr080, pt: { hub: { [key]: "x" } } };
    expect(() => buildBundles(baseBundles, { bad })).toThrow(`bad:pt: unsafe key "hub.${key}"`);
  });
});
