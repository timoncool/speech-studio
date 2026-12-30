// @vitest-environment happy-dom
import type { ParseKeys, TypeOptions } from "i18next";
import { expect, expectTypeOf, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr072";
import { baseBundles, bundles, LANGS, type LocaleAdditions } from "../src/locales/additions";
import pr072 from "../src/locales/additions/pr072.json";

const languages = ["en", "ru", "zh", "es", "pt", "fr", "tr"] as const;
const fields = ["hint", "checking", "notRegistered", "unavailable", "ready"] as const;
type Field = typeof fields[number];
type Path = `settings.voxcpm2.${Field}`;
const reason = "Audio service offline";
const expected = {
  en: {
    hint: "VoxCPM2 generates audio at 48 kHz. Voice cloning requires a WAV sample. A transcript is optional.",
    checking: "Checking engine availability…",
    notRegistered: "The engine is not registered, even if the files have already been downloaded.",
    unavailable: "The engine is temporarily unavailable: {{reason}}",
    ready: "VoxCPM2 is ready for speech synthesis.",
  },
  ru: {
    hint: "VoxCPM2 создаёт звук с частотой 48 кГц. Для клонирования голоса нужен образец WAV. Расшифровка необязательна.",
    checking: "Проверяем доступность движка…",
    notRegistered: "Движок не зарегистрирован, даже если файлы уже скачаны.",
    unavailable: "Движок временно недоступен: {{reason}}",
    ready: "VoxCPM2 доступен для озвучки.",
  },
  zh: {
    hint: "VoxCPM2 生成的音频采样率为 48 kHz。克隆声音需要 WAV 样本，转写文本可选。",
    checking: "正在检查引擎是否可用…",
    notRegistered: "即使文件已下载，引擎仍未注册。",
    unavailable: "引擎暂时不可用：{{reason}}",
    ready: "VoxCPM2 可用于语音合成。",
  },
  es: {
    hint: "VoxCPM2 genera audio a 48 kHz. Para clonar una voz se necesita una muestra WAV. La transcripción es opcional.",
    checking: "Comprobando la disponibilidad del motor…",
    notRegistered: "El motor no está registrado, aunque ya se hayan descargado los archivos.",
    unavailable: "El motor no está disponible temporalmente: {{reason}}",
    ready: "VoxCPM2 está disponible para la síntesis de voz.",
  },
  pt: {
    hint: "O VoxCPM2 gera áudio a 48 kHz. Para clonar uma voz, é necessário ter uma amostra WAV. A transcrição é opcional.",
    checking: "Verificando a disponibilidade do mecanismo…",
    notRegistered: "O mecanismo não está registrado, mesmo que os arquivos já tenham sido baixados.",
    unavailable: "O mecanismo está temporariamente indisponível: {{reason}}",
    ready: "O VoxCPM2 está disponível para síntese de voz.",
  },
  tr: {
    hint: "VoxCPM2, 48 kHz hızında ses üretir. Ses klonlama için WAV biçiminde bir örnek gerekir. Döküm isteğe bağlıdır.",
    checking: "Motorun kullanılabilirliği kontrol ediliyor…",
    notRegistered: "Dosyalar indirilmiş olsa bile motor kayıtlı değil.",
    unavailable: "Motor geçici olarak kullanılamıyor: {{reason}}",
    ready: "VoxCPM2 konuşma sentezine hazır.",
  },
  fr: {
    hint: "VoxCPM2 génère du son à 48 kHz. Le clonage vocal nécessite un échantillon WAV. La transcription est facultative.",
    checking: "Vérification de la disponibilité du moteur…",
    notRegistered: "Le moteur n’est pas enregistré, même si les fichiers ont déjà été téléchargés.",
    unavailable: "Le moteur est temporairement indisponible : {{reason}}",
    ready: "VoxCPM2 est disponible pour la synthèse vocale.",
  },
} satisfies Record<typeof languages[number], Record<Field, string>>;

const actions = {
  en: { downloadOne: "Download", redownload: "Re-download" },
  ru: { downloadOne: "Скачать", redownload: "Перекачать" },
  zh: { downloadOne: "下载", redownload: "重新下载" },
  es: { downloadOne: "Descargar", redownload: "Re-descargar" },
  pt: { downloadOne: "Baixar", redownload: "Baixar de novo" },
  tr: { downloadOne: "İndir", redownload: "Yeniden indir" },
  fr: { downloadOne: "Télécharger", redownload: "Retélécharger" },
};

function validate(pack: typeof pr072, base = baseBundles) {
  expect(Object.keys(pack).sort()).toEqual([...languages].sort());
  for (const lang of languages) {
    expect(base[lang].setup.downloadOne, lang + ":setup.downloadOne").toBe(actions[lang].downloadOne);
    expect(base[lang].settings.redownload, lang + ":settings.redownload").toBe(actions[lang].redownload);
    expect(Object.keys(pack[lang]), lang).toEqual(["settings"]);
    expect(Object.keys(pack[lang].settings), lang).toEqual(["voxcpm2"]);
    const messages = pack[lang].settings.voxcpm2;
    for (const field of fields) {
      const label = lang + ":settings.voxcpm2." + field;
      expect(Object.hasOwn(messages, field), label).toBe(true);
      const value = messages[field];
      expect(value, label).toBeTypeOf("string");
      expect(value.trim(), label).not.toBe("");
      expect(value, label).not.toBe(field);
      expect(value, label).not.toContain("settings.voxcpm2.");
      expect(/\p{Script=Cyrillic}/u.test(value), label).toBe(lang === "ru");
      if (lang !== "en") expect(value, label).not.toBe(pack.en.settings.voxcpm2[field]);
      const parts = value.split("{{reason}}");
      expect(parts, label).toHaveLength(field === "unavailable" ? 2 : 1);
      expect(parts.join(""), label).not.toMatch(/[{}<>]/);
      expect(value, label).toBe(expected[lang][field]);
    }
    expect(Object.keys(messages).sort(), lang).toEqual([...fields].sort());
  }
}

it("registers all five strict keys", () => {
  expectTypeOf<LocaleAdditions["pr072"]>().toEqualTypeOf<typeof pr072.en>();
  expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
  expectTypeOf<Path>().toExtend<ParseKeys>();
  expectTypeOf<"settings.voxcpm2.unknown">().not.toExtend<ParseKeys>();
  expect(LANGS).toEqual(languages);
});

it("resolves 35 VoxCPM2 messages and the shared controls without fallback", async () => {
  validate(pr072);
  const request = vi.fn().mockResolvedValue(new Response());
  vi.stubGlobal("fetch", request);
  const previous = document.documentElement.lang;
  try {
    const { default: i18n } = await import("../src/lib/i18n");
    expect(request).toHaveBeenCalledWith("/settings/ui-lang", expect.objectContaining({ method: "PUT" }));
    for (const lang of languages) {
      const base = baseBundles[lang];
      const shared = [
        ["common.cancel", base.common.cancel],
        ["settings.notInstalled", base.settings.notInstalled],
        ["settings.redownload", actions[lang].redownload],
        ["setup.downloadOne", actions[lang].downloadOne],
        ["setup.noVramShort", base.setup.noVramShort],
        ["setup.catalogError", base.setup.catalogError],
        ["url.retry", base.url.retry],
        ["speech.engineUnavailable", base.speech.engineUnavailable],
      ] as const;
      const own = fields.map(field => [`settings.voxcpm2.${field}`, expected[lang][field]] as const);
      for (const [path, value] of [...own, ...shared]) {
        const label = lang + ":" + path;
        expect(bundles[lang], label).toHaveProperty(path, value);
        expect(i18n.getResource(lang, "t", path), label).toBe(value);
        expect(i18n.getFixedT(lang)(path, { reason, returnDetails: true }), label).toMatchObject({
          usedLng: lang, usedNS: "t", res: value.replace("{{reason}}", reason),
        });
      }
    }
  } finally {
    document.documentElement.lang = previous;
    vi.unstubAllGlobals();
  }
});

it.each(["all", "zh"])("rejects a missing leaf in %s", scope => {
  const copy = structuredClone(pr072);
  for (const lang of languages) {
    if (scope === "all" || lang === scope) Reflect.deleteProperty(copy[lang].settings.voxcpm2, "hint");
  }
  expect(() => validate(copy)).toThrow((scope === "all" ? "en" : scope) + ":settings.voxcpm2.hint");
});

it.each([
  ["unavailable", expected.fr.unavailable.replace("reason", "cause")],
  ["unavailable", expected.fr.unavailable + "{{reason}}"],
  ["checking", expected.fr.checking + "{{reason}}"],
  ["checking", expected.en.checking],
  ["ready", " "],
  ["ready", "settings.voxcpm2.ready"],
  ["hint", expected.fr.hint.replace("48", "24")],
  ["hint", expected.fr.hint.replace("facultative", "obligatoire")],
  ["hint", expected.fr.hint.replace("nécessite", "accepte")],
] as const)("rejects invalid fr %s: %s", (field, value) => {
  const copy = structuredClone(pr072);
  copy.fr.settings.voxcpm2[field] = value;
  expect(() => validate(copy)).toThrow("fr:settings.voxcpm2." + field);
});

it.each(languages)("rejects swapped download actions in %s", lang => {
  const copy = structuredClone(baseBundles);
  const { setup, settings } = copy[lang];
  [setup.downloadOne, settings.redownload] = [settings.redownload, setup.downloadOne];
  expect(() => validate(pr072, copy)).toThrow(lang + ":setup.downloadOne");
});

it("rejects swapped statuses without relying on placeholders", () => {
  const copy = structuredClone(pr072);
  const labels = copy.es.settings.voxcpm2;
  [labels.ready, labels.notRegistered] = [labels.notRegistered, labels.ready];
  expect(() => validate(copy)).toThrow("es:settings.voxcpm2.notRegistered");
});
