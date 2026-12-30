import type { ParseKeys, TypeOptions } from "i18next";
import { describe, expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr070";
import { baseBundles, bundles, LANGS, type LocaleAdditions } from "../src/locales/additions";
import pr070 from "../src/locales/additions/pr070.json";

const languages = ["en", "ru", "zh", "es", "pt", "fr", "tr"] as const;
const parameters = {
  title: "", hint: "", license: "", cudaMissing: "", backend: "", gpu: "", codecWindow: "", cache: "",
  text: "n", add: "", remove: "n", voice: "n", noVoice: "", noTranscript: "", voicesFailed: "",
  seed: "n", invalidText: "n", invalidSeed: "n", saveFailed: "", start: "", running: "", cancelled: "",
  done: "", requestFailed: "message", networkFailed: "", streamInvalid: "", incomplete: "",
  result: "n", play: "n", download: "n",
} as const;
const shared = [
  "common.cancel", "settings.auto", "settings.notInstalled", "setup.installed",
  "setup.downloadOne", "settings.redownload", "setup.noVramShort",
] as const;
type Language = (typeof languages)[number];
type Field = keyof typeof parameters;
type Path = `settings.fishBatch.${Field}` | (typeof shared)[number];

const actions = {
  en: [/^Start batch/, /^Generating/, /cancelled/, /All recordings received/, /^Play/, /^Download/, /^Cancel/],
  ru: [/^Запустить пакет/, /^Идёт озвучка/, /отменена/, /Все записи получены/, /^Прослушать/, /^Скачать/, /^Отмен/],
  zh: [/^开始批量/, /^正在合成/, /取消语音/, /收到全部录音/, /^播放/, /^下载/, /取消/],
  es: [/^Iniciar lote/, /^Sintetizando/, /cancelada/, /recibido todas/, /^Reproducir/, /^Descargar/, /^Cancelar/],
  pt: [/^Iniciar lote/, /^Sintetizando/, /cancelada/, /Todas as gravações/, /^Reproduzir/, /^Baixar/, /^Cancelar/],
  tr: [/^Toplu işlemi başlat/, /oluşturuluyor/, /iptal edildi/, /Tüm kayıtlar alındı/, /kaydı oynat/, /WAV olarak indir/, /^İptal/],
  fr: [/^Lancer le lot/, /en cours/, /annulée/, /Tous les enregistrements/, /^Écouter/, /^Télécharger/, /^Annuler/],
} as const;

function validate(pack: typeof pr070) {
  const entries: { lang: Language; path: Path; value: string }[] = [];
  expect(Object.keys(pack).sort()).toEqual([...languages].sort());
  for (const lang of languages) {
    expect(Object.keys(pack[lang]), lang).toEqual(["settings"]);
    expect(Object.keys(pack[lang].settings), lang).toEqual(["fishBatch"]);
    const labels = pack[lang].settings.fishBatch;
    const [start, running, cancelled, done, play, download] = actions[lang];
    const meanings: Partial<Record<Field, RegExp>> = {
      start, running, cancelled, done, play, download,
      title: /Fish S2 Pro/, hint: /1–4.*\b1200\b.*CUDA/u, license: /Fish Audio Research License/,
      cudaMissing: /CUDA.*CPU.*Vulkan/, gpu: /CUDA/, invalidText: /NUL.*\b1200\b/u,
      invalidSeed: /\b0\b.*\b4294967295\b/, streamInvalid: /WAV/,
    };
    for (const field of Object.keys(parameters) as Field[]) {
      const path = `settings.fishBatch.${field}` as const;
      const where = `${lang}:${path}`;
      const value = labels[field];
      expect(Object.hasOwn(labels, field), where).toBe(true);
      expect(value, where).toBeTypeOf("string");
      expect(value.trim(), where).not.toBe("");
      expect(value.trim(), where).not.toBe(field);
      expect(value, where).not.toContain("settings.fishBatch.");
      if (lang !== "en") expect(value, where).not.toBe(pack.en.settings.fishBatch[field]);
      expect(/\p{Script=Cyrillic}/u.test(value), where).toBe(lang === "ru");
      const parameter = parameters[field];
      const token = `{{${parameter}}}`;
      if (parameter) expect(value, where).toContain(token);
      expect(parameter ? value.replace(token, "") : value, where).not.toMatch(/[{}<>]/);
      const meaning = meanings[field];
      if (meaning) expect(value, where).toMatch(meaning);
      entries.push({ lang, path, value });
    }
    expect(Object.keys(labels).sort(), lang).toEqual(Object.keys(parameters).sort());
  }
  return entries;
}

describe("Fish S2 Pro batch translations", () => {
  it("registers every path with strict i18next types", () => {
    expectTypeOf<LocaleAdditions["pr070"]>().toEqualTypeOf<typeof pr070.en>();
    expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
    expectTypeOf<Path>().toExtend<ParseKeys>();
    expectTypeOf<"settings.fishBatch.missing">().not.toExtend<ParseKeys>();
    expect(LANGS).toEqual(languages);
  });

  it("resolves 210 new and 49 shared strings from their own language and namespace", async () => {
    const entries = validate(pr070);
    expect(entries).toHaveLength(210);
    for (const lang of languages) {
      const base = baseBundles[lang];
      expect(base.common.cancel, lang).toMatch(actions[lang][6]);
      for (const path of shared) {
        const value = path.split(".").reduce<unknown>((branch, key) => Reflect.get(branch as object, key), base);
        if (typeof value !== "string" || !value.trim()) throw new Error(`${lang}:${path}`);
        entries.push({ lang, path, value });
      }
    }
    expect(entries).toHaveLength(259);
    const fetch = vi.fn().mockResolvedValue(new Response());
    vi.stubGlobal("fetch", fetch);
    try {
      const { default: i18n } = await import("../src/lib/i18n");
      expect(fetch).toHaveBeenCalledWith("/settings/ui-lang", expect.objectContaining({ method: "PUT" }));
      const message = "CUDA: device busy";
      for (const { lang, path, value } of entries) {
        const where = `${lang}:${path}`;
        expect(bundles[lang], where).toHaveProperty(path, value);
        expect(i18n.getResource(lang, "t", path), where).toBe(value);
        const result = i18n.getFixedT(lang)(path, { n: 3, message, returnDetails: true });
        expect(result.usedLng, where).toBe(lang);
        expect(result.usedNS, where).toBe("t");
        expect(result.res, where).toBe(value.replace("{{n}}", "3").replace("{{message}}", message));
      }
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("rejects a missing key even when absent from every language", () => {
    const copy = structuredClone(pr070);
    for (const lang of languages) Reflect.deleteProperty(copy[lang].settings.fishBatch, "seed");
    expect(() => validate(copy)).toThrow("en:settings.fishBatch.seed");
  });

  it("rejects a missing local key even with English available", () => {
    const copy = structuredClone(pr070);
    Reflect.deleteProperty(copy.zh.settings.fishBatch, "text");
    expect(() => validate(copy)).toThrow("zh:settings.fishBatch.text");
  });

  it.each([
    ["pt", "text", "Texto {{numero}}"], ["es", "seed", "Semilla {{n}} {{n}}"],
    ["zh", "add", "添加 {{n}}"], ["fr", "cache", pr070.en.settings.fishBatch.cache],
    ["en", "cache", "  "], ["es", "backend", "settings.fishBatch.backend"], ["en", "hint", "hint"],
    ["fr", "cache", "<b>Codes"], ["pt", "invalidSeed", "Texto {{n}} 0 a 4294967296"],
    ["en", "hint", "1–4 texts, 1200 characters. CPU."],
  ] as const)("rejects malformed %s:%s", (lang, field, value) => {
    const copy = structuredClone(pr070);
    copy[lang].settings.fishBatch[field] = value;
    expect(() => validate(copy)).toThrow(`${lang}:settings.fishBatch.${field}`);
  });

  it.each(languages)("rejects swapped actions and statuses in %s", (lang) => {
    for (const [first, second] of [["start", "cancelled"], ["running", "done"], ["play", "download"]] as const) {
      const copy = structuredClone(pr070);
      const labels = copy[lang].settings.fishBatch;
      [labels[first], labels[second]] = [labels[second], labels[first]];
      expect(() => validate(copy)).toThrow(`${lang}:settings.fishBatch.${first}`);
    }
  });
});
