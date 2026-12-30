import type { ParseKeys, TypeOptions } from "i18next";
import { describe, expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr073";
import { bundles, LANGS, type LocaleAdditions } from "../src/locales/additions";
import pr073 from "../src/locales/additions/pr073.json";

const languages = ["en", "ru", "zh", "es", "pt", "fr", "tr"] as const;
const keys = [
  ["higgsModel", "settings.higgsModel"],
  ["higgsModelHint", "settings.higgsModelHint"],
  ["higgsModelSaved", "settings.higgsModelSaved"],
  ["higgsModelApply", "settings.higgsModelApply"],
  ["higgsModelClear", "settings.higgsModelClear"],
] as const;
type Language = (typeof languages)[number];
type Field = (typeof keys)[number][0];
type Path = (typeof keys)[number][1];

const expected = {
  en: {
    higgsModel: "External Higgs Audio v3 model folder",
    higgsModelHint: "Enter the absolute path to the folder. The server checks that it contains exactly one .gguf file, plus config.json and tokenizer.json.",
    higgsModelSaved: "Saved folder:",
    higgsModelApply: "Apply",
    higgsModelClear: "Clear selection",
  },
  ru: {
    higgsModel: "Папка внешней модели Higgs Audio v3",
    higgsModelHint: "Укажите абсолютный путь к папке. Сервер проверит, что в ней есть ровно один файл .gguf, а также config.json и tokenizer.json.",
    higgsModelSaved: "Сохранённая папка:",
    higgsModelApply: "Применить",
    higgsModelClear: "Снять выбор",
  },
  zh: {
    higgsModel: "外部 Higgs Audio v3 模型文件夹",
    higgsModelHint: "请输入文件夹的绝对路径。服务器将检查该文件夹中是否有且仅有一个 .gguf 文件，以及是否包含 config.json 和 tokenizer.json。",
    higgsModelSaved: "已保存的文件夹：",
    higgsModelApply: "应用",
    higgsModelClear: "取消选择",
  },
  es: {
    higgsModel: "Carpeta del modelo externo Higgs Audio v3",
    higgsModelHint: "Introduce la ruta absoluta de la carpeta. El servidor comprobará que contiene exactamente un archivo .gguf, además de config.json y tokenizer.json.",
    higgsModelSaved: "Carpeta guardada:",
    higgsModelApply: "Aplicar",
    higgsModelClear: "Quitar selección",
  },
  pt: {
    higgsModel: "Pasta do modelo externo Higgs Audio v3",
    higgsModelHint: "Informe o caminho absoluto da pasta. O servidor verificará se ela contém exatamente um arquivo .gguf, além de config.json e tokenizer.json.",
    higgsModelSaved: "Pasta salva:",
    higgsModelApply: "Aplicar",
    higgsModelClear: "Desmarcar pasta",
  },
  tr: {
    higgsModel: "Harici Higgs Audio v3 model klasörü",
    higgsModelHint: "Klasörün mutlak yolunu girin. Sunucu, klasörde tam olarak bir .gguf dosyasının yanı sıra config.json ve tokenizer.json dosyalarının bulunduğunu denetler.",
    higgsModelSaved: "Kayıtlı klasör:",
    higgsModelApply: "Uygula",
    higgsModelClear: "Seçimi temizle",
  },
  fr: {
    higgsModel: "Dossier du modèle externe Higgs Audio v3",
    higgsModelHint: "Indiquez le chemin absolu du dossier. Le serveur vérifiera que le dossier contient exactement un fichier .gguf, ainsi que config.json et tokenizer.json.",
    higgsModelSaved: "Dossier enregistré :",
    higgsModelApply: "Appliquer",
    higgsModelClear: "Désélectionner le dossier",
  },
} satisfies Record<Language, Record<Field, string>>;

function validate(pack: typeof pr073) {
  const messages: { lang: Language; path: Path; value: string }[] = [];
  expect(Object.keys(pack).sort()).toEqual([...languages].sort());
  for (const lang of languages) {
    expect(Object.keys(pack[lang]), lang).toEqual(["settings"]);
    const { settings } = pack[lang];
    for (const [field, path] of keys) {
      const label = `${lang}:${path}`;
      expect(Object.hasOwn(settings, field), label).toBe(true);
      const value = settings[field];
      expect(value, label).toBeTypeOf("string");
      expect(value.trim(), label).not.toBe("");
      expect(value, label).not.toContain(field);
      expect(value, label).not.toMatch(/[{}<>]/);
      if (lang !== "en") expect(value, label).not.toBe(pack.en.settings[field]);
      expect(value, label).toBe(expected[lang][field]);
      messages.push({ lang, path, value });
    }
    expect(Object.keys(settings).sort(), lang).toEqual(keys.map(([field]) => field).sort());
  }
  return messages;
}

describe("Higgs Audio v3 external model folder translations", () => {
  it("registers the five settings keys with strict i18next types", () => {
    expectTypeOf<LocaleAdditions["pr073"]>().toEqualTypeOf<typeof pr073.en>();
    expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
    expectTypeOf<Path>().toExtend<ParseKeys>();
    expectTypeOf<"settings.higgsModelUnknown">().not.toExtend<ParseKeys>();
    expect(LANGS).toEqual(languages);
  });

  it("resolves all 35 messages from their own resources without fallback", async () => {
    const messages = validate(pr073);
    expect(messages).toHaveLength(35);
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
    try {
      const { default: i18n } = await import("../src/lib/i18n");
      for (const { lang, path, value } of messages) {
        const label = `${lang}:${path}`;
        expect(bundles[lang], label).toHaveProperty(path, value);
        expect(i18n.getResource(lang, "t", path), label).toBe(value);
        const result = i18n.getFixedT(lang)(path, { returnDetails: true });
        expect(result.usedLng, label).toBe(lang);
        expect(result.usedNS, label).toBe("t");
        expect(result.res, label).toBe(value);
      }
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("rejects a key missing from every language", () => {
    const copy = structuredClone(pr073);
    for (const lang of languages) Reflect.deleteProperty(copy[lang].settings, "higgsModelSaved");
    expect(() => validate(copy)).toThrow("en:settings.higgsModelSaved");
  });

  it("rejects a missing local key even when English has it", () => {
    const copy = structuredClone(pr073);
    Reflect.deleteProperty(copy.zh.settings, "higgsModel");
    expect(() => validate(copy)).toThrow("zh:settings.higgsModel");
  });

  it.each(["settings.higgsModelClear", "higgsModelClear"])("rejects the raw key %s", (key) => {
    const copy = structuredClone(pr073);
    copy.ru.settings.higgsModelClear = key;
    expect(() => validate(copy)).toThrow("ru:settings.higgsModelClear");
  });

  it("rejects an English copy", () => {
    const copy = structuredClone(pr073);
    copy.pt.settings.higgsModelSaved = copy.en.settings.higgsModelSaved;
    expect(() => validate(copy)).toThrow("pt:settings.higgsModelSaved");
  });

  it.each([" {{path}}", " <b"])("rejects interpolation or broken markup: %s", (suffix) => {
    const copy = structuredClone(pr073);
    copy.fr.settings.higgsModel += suffix;
    expect(() => validate(copy)).toThrow("fr:settings.higgsModel");
  });

  it("rejects swapped apply and clear buttons", () => {
    const copy = structuredClone(pr073);
    const settings = copy.es.settings;
    [settings.higgsModelApply, settings.higgsModelClear] = [settings.higgsModelClear, settings.higgsModelApply];
    expect(() => validate(copy)).toThrow("es:settings.higgsModelApply");
  });

  it.each(["config.json", "tokenizer.json", ".gguf"])("rejects a hint missing %s", (file) => {
    const copy = structuredClone(pr073);
    copy.fr.settings.higgsModelHint = copy.fr.settings.higgsModelHint.replace(file, "");
    expect(() => validate(copy)).toThrow("fr:settings.higgsModelHint");
  });

  it("rejects an incorrect number of .gguf files", () => {
    const copy = structuredClone(pr073);
    copy.ru.settings.higgsModelHint = copy.ru.settings.higgsModelHint.replace("ровно один файл", "два файла");
    expect(() => validate(copy)).toThrow("ru:settings.higgsModelHint");
  });
});
