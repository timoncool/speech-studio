import { expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/hubReport";
import type { ParseKeys, TypeOptions } from "i18next";
import { bundles, type LocaleAdditions } from "../src/locales/additions";
import hubReport from "../src/locales/additions/hubReport.json";
import { issueReportUrl, reportTemplate } from "../src/lib/links";
import { previewRequest } from "../src/lib/reportPreview";

const keys = [
  "review", "publicContent", "formatNotice", "hubOnly", "identifiers", "editDraft",
  "includeLog", "emptyLog", "githubPrefill", "cleanTemplate", "stale", "forbidden",
  "installId", "machineId", "included", "excluded", "versionLabel", "deviceInfo",
] as const;
const langs = ["en", "ru", "zh", "es", "pt", "fr", "tr"] as const;
const kinds = ["bug", "idea", "question"] as const;

it("registers the strict report keys", () => {
  expectTypeOf<LocaleAdditions["hubReport"]>().toEqualTypeOf<typeof hubReport.en>();
  expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
  expectTypeOf<`report.${typeof keys[number]}`>().toExtend<ParseKeys>();
  expectTypeOf<"report.noSuchKey">().not.toExtend<ParseKeys>();
});

function checkTranslations(pack: typeof hubReport) {
  const names = (text: string) => Array.from(text.matchAll(/{{\s*([\w.]+)\s*}}/g), match => match[1]).sort();
  for (const lang of langs) {
    const local = pack[lang].report;
    const merged = bundles[lang].report as Record<string, string>;
    expect(Object.keys(local).sort()).toEqual([...keys].sort());
    for (const key of keys) {
      const value = local[key];
      expect(value.trim()).not.toBe("");
      expect(value).not.toBe(key);
      expect(value).not.toBe("report." + key);
      expect(merged[key]).toBe(value);
      expect(names(value)).toEqual(names(pack.en.report[key]));
      if (lang !== "en") expect(value).not.toBe(pack.en.report[key]);
    }
  }
}

it("checks every key in the pack and assembled locales, and detects a missing French translation", () => {
  checkTranslations(hubReport);
  const incomplete = structuredClone(hubReport);
  Reflect.deleteProperty(incomplete.fr.report, "hubOnly");
  expect(() => checkTranslations(incomplete)).toThrow();
});

const gpu = { name: "RTX 4090", driverVersion: "581.29" };
const fields = { what: "  Playback stops  ", steps: "  Press play ", expected: " Sound " };

it.each(kinds)("maps %s to the actual template without a log or identifiers", kind => {
  const draft = { ...fields, kind, log: "private", install: "id", machine: "other" };
  const clean = reportTemplate(draft, false, "1.0.0", gpu);
  const template = { bug: "1-bug.yml", idea: "2-idea.yml", question: "3-question.yml" }[kind];
  expect(clean.url).toBe("https://github.com/timoncool/speech-studio/issues/new?template=" + template);
  const agent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Windows");
  try {
    const result = reportTemplate(draft, true, "1.0.0", gpu);
    const details = { version: "1.0.0", os: "Windows", gpu: "RTX 4090" };
    expect(Object.fromEntries(new URL(result.url).searchParams)).toEqual({
      template,
      ...{
        bug: { what: "Playback stops", steps: "Press play", expected: "Sound", ...details },
        idea: { problem: "Playback stops", idea: "Press play", examples: "Sound" },
        question: { question: "Playback stops", ...details },
      }[kind],
    });
    expect(new URL(issueReportUrl("1.0.0", gpu)).pathname).toMatch(/issues\/new\/choose$/);
  } finally {
    agent.mockRestore();
  }
  expect(previewRequest(draft, false)).toEqual({
    action: "preview", kind, what: "Playback stops", includeLog: false,
    ...(kind === "question" ? {} : { steps: "Press play", expected: "Sound" }),
  });
});

it("can prefill an explicitly approved Turkish question without app identifiers", () => {
  const result = reportTemplate({ kind: "question", what: "Ses yok", steps: "", expected: "" }, true, "1.0.0");
  expect(result.omitted).toBe(false);
  expect(new URL(result.url).searchParams.get("question")).toBe("Ses yok");
});

it("falls back to the clean template as a whole and never adds arbitrary hardware strings", () => {
  for (const value of [
    "alice@example.com", "sk-or-123456789", "Bearer abc", "password: foo", "user Alice", "10.1.2.3",
    "C:\\Users\\private", "//host/share", "/home/me", "https://host/?token=one", "abcd1234", "play ".repeat(90),
    "播放".repeat(150),
  ]) {
    const draft = { ...fields, kind: "bug" as const, expected: value };
    const result = reportTemplate(draft, true, "1.0.0", gpu);
    expect(result.omitted).toBe(true);
    expect(result.url).toBe(reportTemplate(draft, false, "1.0.0", gpu).url);
  }
  const safe = reportTemplate({ ...fields, kind: "bug" }, true, "private", { name: "secret" });
  expect(safe.url).not.toMatch(/secret|private|package=/);
});
