import type { ParseKeys, TypeOptions } from "i18next";
import { describe, expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr026";
import { bundles, LANGS, type LocaleAdditions } from "../src/locales/additions";
import pr026 from "../src/locales/additions/pr026.json";

const languages = ["en", "ru", "zh", "es", "pt", "fr", "tr"] as const;
const paths = [
  "book.processing",
  "book.loadingChapter",
  "book.counting",
  "book.importing",
  "book.cancelFailed",
] as const;
type Language = (typeof languages)[number];
type Path = (typeof paths)[number];

const expected: Record<Language, Record<Path, string>> = {
  en: {
    "book.processing": "Parsing book…",
    "book.loadingChapter": "Loading chapter…",
    "book.counting": "Counting changes…",
    "book.importing": "Importing book…",
    "book.cancelFailed": "Could not cancel the operation",
  },
  ru: {
    "book.processing": "Разбираем книгу…",
    "book.loadingChapter": "Загружаем главу…",
    "book.counting": "Подсчитываем изменения…",
    "book.importing": "Импортируем книгу…",
    "book.cancelFailed": "Не удалось отменить операцию",
  },
  zh: {
    "book.processing": "正在解析图书…",
    "book.loadingChapter": "正在加载章节…",
    "book.counting": "正在统计更改…",
    "book.importing": "正在导入图书…",
    "book.cancelFailed": "未能取消操作",
  },
  es: {
    "book.processing": "Analizando el libro…",
    "book.loadingChapter": "Cargando el capítulo…",
    "book.counting": "Contando los cambios…",
    "book.importing": "Importando el libro…",
    "book.cancelFailed": "No se pudo cancelar la operación",
  },
  pt: {
    "book.processing": "Analisando o livro…",
    "book.loadingChapter": "Carregando o capítulo…",
    "book.counting": "Contando as alterações…",
    "book.importing": "Importando o livro…",
    "book.cancelFailed": "Não foi possível cancelar a operação",
  },
  tr: {
    "book.processing": "Kitap ayrıştırılıyor…",
    "book.loadingChapter": "Bölüm yükleniyor…",
    "book.counting": "Değişiklikler sayılıyor…",
    "book.importing": "Kitap içe aktarılıyor…",
    "book.cancelFailed": "İşlem iptal edilemedi",
  },
  fr: {
    "book.processing": "Analyse du livre…",
    "book.loadingChapter": "Chargement du chapitre…",
    "book.counting": "Décompte des modifications…",
    "book.importing": "Importation du livre…",
    "book.cancelFailed": "Impossible d’annuler l’opération",
  },
};

const reasons = {
  en: "Server unavailable",
  ru: "Сервер недоступен",
  zh: "服务器不可用",
  es: "Servidor no disponible",
  pt: "Servidor indisponível",
  tr: "Sunucuya ulaşılamıyor",
  fr: "Serveur indisponible",
};

function validate(pack: typeof pr026) {
  expect(Object.keys(pack).sort()).toEqual([...languages].sort());
  for (const lang of languages) {
    expect(Object.keys(pack[lang]), lang).toEqual(["book"]);
    const fields = new Map(Object.entries(pack[lang].book));
    for (const path of paths) {
      const label = `${lang}:${path}`;
      const field = path.slice("book.".length);
      const value = fields.get(field);
      if (typeof value !== "string" || !value.trim() || value.trim() === path || value.trim() === field) {
        throw new Error(`${label}: missing or invalid translation`);
      }
      expect(value, label).not.toMatch(/[<>{}]/);
      if (lang !== "en") expect(value, label).not.toBe(expected.en[path]);
      if (path === "book.cancelFailed") {
        expect(`${value}: ${reasons[lang]}`, label).toMatch(/^[^:：]*\p{L}: [^:：]+$/u);
      }
      expect(value, label).toBe(expected[lang][path]);
    }
    expect([...fields.keys()].map((field) => `book.${field}`).sort(), lang).toEqual([...paths].sort());
  }
}

describe("book operation locales", () => {
  it("registers exactly the supported languages and retains strict i18next keys", () => {
    expect(LANGS).toEqual(languages);
    expectTypeOf<LocaleAdditions["pr026"]>().toEqualTypeOf<typeof pr026.en>();
    expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
    expectTypeOf<Path>().toExtend<ParseKeys>();
    expectTypeOf<"book.unknownOperation">().not.toExtend<ParseKeys>();
  });

  it("resolves all 35 messages in their own language without fallback", async () => {
    validate(pr026);
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
    try {
      const { default: i18n } = await import("../src/lib/i18n");
      let checked = 0;
      for (const lang of languages) {
        const t = i18n.getFixedT(lang);
        for (const path of paths) {
          const label = `${lang}:${path}`;
          const value = expected[lang][path];
          expect(bundles[lang], label).toHaveProperty(path, value);
          expect(i18n.getResource(lang, "t", path), label).toBe(value);
          const result = t(path, { returnDetails: true });
          expect(result.usedLng, label).toBe(lang);
          expect(result.usedNS, label).toBe("t");
          expect(result.res, label).toBe(value);
          checked++;
        }
      }
      expect(checked).toBe(35);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("rejects a path missing in every language", () => {
    const copy = structuredClone(pr026);
    for (const lang of languages) Reflect.deleteProperty(copy[lang].book, "counting");
    expect(() => validate(copy)).toThrow("en:book.counting");
  });

  it("rejects a missing local translation even when English has it", () => {
    const copy = structuredClone(pr026);
    Reflect.deleteProperty(copy.zh.book, "loadingChapter");
    expect(() => validate(copy)).toThrow("zh:book.loadingChapter");
  });

  it.each([expected.en["book.processing"], "book.processing", "processing", "{{file}}", "<b>Libro</b>", " "])(
    "rejects invalid processing text: %s",
    (value) => {
      const copy = structuredClone(pr026);
      copy.es.book.processing = value;
      expect(() => validate(copy)).toThrow("es:book.processing");
    },
  );

  it("rejects swapped preview and import stages", () => {
    const copy = structuredClone(pr026);
    const book = copy.pt.book;
    [book.counting, book.importing] = [book.importing, book.counting];
    expect(() => validate(copy)).toThrow("pt:book.counting");
  });

  it("rejects a colon that would duplicate the client separator", () => {
    const copy = structuredClone(pr026);
    copy.fr.book.cancelFailed += ":";
    expect(() => validate(copy)).toThrow("fr:book.cancelFailed");
  });
});
