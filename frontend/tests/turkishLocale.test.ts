import { expect, it, vi } from "vitest";
import { LANGS as supportedLanguages } from "../src/locales/additions";
import tr from "../src/locales/tr.json";

it("includes Turkish in every addition", () => {
  const packs = import.meta.glob<string>("../src/locales/additions/*.json", {
    eager: true, query: "?raw", import: "default",
  });
  expect(Object.keys(packs).length).toBeGreaterThan(0);
  for (const [path, json] of Object.entries(packs)) {
    expect(JSON.parse(json), path).toHaveProperty("tr", expect.any(Object));
  }
});

it("switches to Turkish in place and uses Turkish base and addition resources", async () => {
  const saved = localStorage.getItem("lang");
  const htmlLang = document.documentElement.getAttribute("lang");
  const title = document.title;
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
  try {
    const { default: i18n, LANGS, interfaceLanguageName, setLang } = await import("../src/lib/i18n");
    expect(supportedLanguages).toContain("tr");
    expect(LANGS).toContain("tr");
    expect(interfaceLanguageName("tr")).toBe("Türkçe");
    setLang("en");
    const englishTitle = document.title;
    setLang("tr");
    expect(localStorage.getItem("lang")).toBe("tr");
    expect(document.documentElement.lang).toBe("tr");
    expect(document.title).not.toBe(englishTitle);
    expect(document.title).toBe(`${tr.app.name} - ${tr.app.tagline}`);
    expect(i18n.t("common.cancel", { returnDetails: true })).toMatchObject({
      usedLng: "tr", res: "İptal",
    });
    expect(i18n.t("quality.recognitionAdvisoryLimit", { n: 3, returnDetails: true })).toMatchObject({
      usedLng: "tr", res: "Sözcük değişimi içeren gizli kayıt sayısı: 3.",
    });
    i18n.off("languageChanged");
  } finally {
    vi.unstubAllGlobals();
    vi.resetModules();
    if (saved === null) localStorage.removeItem("lang");
    else localStorage.setItem("lang", saved);
    if (htmlLang === null) document.documentElement.removeAttribute("lang");
    else document.documentElement.lang = htmlLang;
    document.title = title;
  }
});
