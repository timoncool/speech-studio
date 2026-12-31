import { readFileSync } from "node:fs";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { bundles, LANGS as supportedLanguages } from "../src/locales/additions";
import type { ChatEntry, ChatTool } from "../src/lib/chat";
import type { CloudStage } from "../src/lib/cloudConsent";
import { SAME_AS_EN } from "./i18nAllowlist";

const LANGS = ["en", "ru", "zh", "es", "pt", "fr", "tr"] as const;
type Lang = (typeof LANGS)[number];
const LOCALES_DIR = join(import.meta.dirname, "..", "src", "locales");

const flatten = (tree: unknown): Record<string, string> => {
  const flat: Record<string, string> = {};
  const walk = (node: unknown, path: string) => {
    if (typeof node === "string") flat[path] = node;
    else if (Array.isArray(node)) node.forEach((v, i) => walk(v, `${path}[${i}]`));
    else if (node && typeof node === "object") {
      for (const [k, v] of Object.entries(node)) walk(v, path ? `${path}.${k}` : k);
    } else throw new Error(`Invalid translation at ${path}`);
  };
  walk(tree, "");
  return flat;
};

const PLURAL = /^(.*)_(zero|one|two|few|many|other)$/;
const isPlural = (key: string) => PLURAL.test(key);
const pluralBase = (key: string) => key.replace(PLURAL, "$1");

const plainKeys = (b: Record<string, string>) => Object.keys(b).filter((k) => !isPlural(k)).sort();
const pluralBases = (b: Record<string, string>) => [...new Set(Object.keys(b).filter(isPlural).map(pluralBase))].sort();
const categoriesOf = (b: Record<string, string>, base: string) =>
  Object.keys(b).filter((k) => isPlural(k) && pluralBase(k) === base).map((k) => k.slice(base.length + 1)).sort();

const placeholders = (s: string) => [...new Set([...s.matchAll(/\{\{\s*([\w.]+)\s*\}\}/g)].map((m) => m[1]))].sort();
const tags = (s: string) => [...s.matchAll(/<\/?[a-z]+>/g)].map((m) => m[0]).sort();
const CYRILLIC = /[Ѐ-ӿ]/;
// The Russian letter ё is the name of a feature (stress and ё marking) and is quoted as is in every language.
const foreignText = (v: string) => v.replace(/ё/g, "");

const others = LANGS.filter((l) => l !== "en");

describe("changing the interface language", () => {
  const request = vi.fn<typeof fetch>();
  const chatKey = "speech-studio:chat";
  const modeKey = "speech-studio:mode";
  let active: typeof import("../src/lib/i18n").default | undefined;

  beforeEach(() => {
    const url = location.href;
    const state = history.state;
    const clean = new URL(url);
    clean.searchParams.delete("lang");
    clean.searchParams.delete("mode");
    history.replaceState(null, "", clean.href);
    const htmlLang = document.documentElement.getAttribute("lang");
    const title = document.title;
    const saved = Array.from({ length: localStorage.length }, (_, index) => {
      const key = localStorage.key(index)!;
      return [key, localStorage.getItem(key)!] as const;
    });
    localStorage.clear();
    request.mockReset().mockResolvedValue(new Response());
    vi.stubGlobal("fetch", request);
    return () => {
      vi.unstubAllGlobals();
      localStorage.clear();
      for (const [key, value] of saved) localStorage.setItem(key, value);
      if (htmlLang === null) document.documentElement.removeAttribute("lang");
      else document.documentElement.lang = htmlLang;
      document.title = title;
      history.replaceState(state, "", url);
    };
  });

  function closeWindow() {
    active?.off("languageChanged");
    active = undefined;
    vi.resetModules();
  }

  afterEach(() => {
    closeWindow();
    vi.doUnmock("../src/lib/api");
    expect(request.mock.calls).toEqual([]);
  });

  async function openWindow(lang: Lang) {
    closeWindow();
    const { default: i18n, setLang, interfaceLanguageName, DUB_LANGS } = await import("../src/lib/i18n");
    active = i18n;

    async function checkLanguage(expected: Lang, startup: boolean) {
      await vi.waitFor(() => expect(i18n.language).toBe(expected));
      expect(document.documentElement.lang).toBe(expected);
      expect(localStorage.getItem("lang")).toBe(expected);
      expect(request.mock.calls).toEqual([["/settings/ui-lang", {
        method: "PUT",
        headers: { "Content-Type": "application/json", ...(startup ? { "x-hub-skip": "1" } : {}) },
        body: JSON.stringify({ lang: expected }),
      }]]);
      request.mockClear();
      const resources = flatten(bundles[expected]);
      expect(document.title).toBe(`${resources["app.name"]} - ${resources["app.tagline"]}`);
      expect(DUB_LANGS.filter(({ code }) => code === expected)).toEqual([
        { code: expected, name: interfaceLanguageName(expected) },
      ]);
      for (const key of ["common.cancel", "assistantProvider.sendFailed"] as const) {
        expect(resources[key]).toBeTruthy();
        expect(i18n.getResource(expected, "t", key)).toBe(resources[key]);
        expect(i18n.t(key, { returnDetails: true })).toMatchObject({
          usedLng: expected, usedNS: "t", res: resources[key],
        });
      }
    }

    await checkLanguage(lang, true);
    return async (next: Lang) => {
      setLang(next);
      await checkLanguage(next, false);
    };
  }

  it("uses each local bundle, restores the initial language and reopens with the saved choice", async () => {
    expect([...supportedLanguages].sort()).toEqual([...LANGS].sort());
    localStorage.setItem("lang", "fr");
    const change = await openWindow("fr");
    for (const lang of supportedLanguages) await change(lang);
    const restore = await openWindow(supportedLanguages.at(-1)!);
    await restore("fr");
    await openWindow("fr");
  });

  it.each([0, 1])("keeps v%i chat and mode without granting cloud access across switches and reopen", async (version) => {
    const selection: Record<string, string> = {};
    const setSelection = vi.fn(async (key: string, value: string) => { selection[key] = value; });
    const unexpected = vi.fn(() => { throw new Error("Unexpected API request"); });
    vi.doMock("../src/lib/api", () => ({
      api: { capabilities: async () => ({ selection: { ...selection } }), setSelection },
      journalApi: { read: unexpected, write: unexpected, clear: unexpected },
      ApiError: class extends Error {}, BASE: "", apiFetch: unexpected, coded: unexpected,
    }));

    const tool = { id: "t1", name: "studio_guide", state: "ok", args: {}, summary: "" } satisfies ChatTool;
    const entry = { id: "a1", role: "assistant", text: "Saved reply", error: null, tools: [tool] } satisfies ChatEntry;
    const conversation = { entries: [entry], model: "saved-model", cost: 0.42 };
    const expected = version === 0 ? conversation : {
      ...conversation, recipient: "openrouter", localCount: 1,
      archived: { agent: { entries: [entry], model: "", cost: 0 } },
    };
    const rawEntry = { ...entry, tools: [{ ...tool, args: { topic: "tags" }, summary: "private" }] };
    const initial = version === 0 ? { ...conversation, entries: [rawEntry] } : expected;
    localStorage.setItem(chatKey, JSON.stringify({ state: initial, version }));
    localStorage.setItem(modeKey, "talk");
    localStorage.setItem("lang", "fr");

    async function openStudio() {
      const change = await openWindow("fr");
      const { useStore } = await import("../src/store");
      const { useChatStore } = await import("../src/lib/chat");
      const cloud = await import("../src/lib/cloudConsent");
      function checkState() {
        expect(useStore.getState().mode).toBe("talk");
        expect(localStorage.getItem(modeKey)).toBe("talk");
        expect(useChatStore.persist.hasHydrated()).toBe(true);
        expect(useChatStore.getState()).toMatchObject({ ...expected, busy: false });
        expect(JSON.parse(localStorage.getItem(chatKey)!)).toStrictEqual({ state: expected, version: 1 });
        expect(unexpected).not.toHaveBeenCalled();
      }
      checkState();
      return { change, checkState, cloud, useChatStore };
    }

    const studio = await openStudio();
    const { CLOUD_STAGES, consentKey } = studio.cloud;
    expect(CLOUD_STAGES.map(consentKey).sort()).toEqual([
      "cloud_ok_assistant", "cloud_ok_director", "cloud_ok_listening", "cloud_ok_speech",
    ]);
    studio.useChatStore.setState({ entries: [structuredClone(rawEntry)], busy: true });
    expect(JSON.parse(localStorage.getItem(chatKey)!)).toStrictEqual({ state: expected, version: 1 });
    studio.useChatStore.setState({ entries: [structuredClone(entry)], busy: false });

    async function answer(cloud: typeof studio.cloud, stage: CloudStage, allow: boolean) {
      const result = cloud.askCloud(stage, "OpenRouter");
      await vi.waitFor(() => expect(cloud.useCloudConsent.getState().asking).toMatchObject({ stage, provider: "OpenRouter" }));
      if (allow) expect(setSelection).not.toHaveBeenCalled();
      cloud.useCloudConsent.getState().asking!.answer(allow);
      expect(await result).toBe(allow);
      expect(cloud.useCloudConsent.getState().asking).toBeNull();
    }

    await answer(studio.cloud, "speech", false);
    for (const lang of supportedLanguages) {
      await studio.change(lang);
      studio.checkState();
      expect(studio.cloud.useCloudConsent.getState().asking).toBeNull();
      expect(setSelection).not.toHaveBeenCalled();
    }
    await answer(studio.cloud, "speech", false);
    expect(setSelection).not.toHaveBeenCalled();
    await answer(studio.cloud, "speech", true);
    expect(setSelection.mock.calls).toEqual([["cloud_ok_speech", "1"]]);
    await studio.change("ru");
    studio.checkState();
    await studio.change("fr");
    const reopened = await openStudio();
    expect(reopened.useChatStore).not.toBe(studio.useChatStore);
    expect(await reopened.cloud.askCloud("speech", "OpenRouter")).toBe(true);
    expect(reopened.cloud.useCloudConsent.getState().asking).toBeNull();
    for (const stage of ["listening", "director", "assistant"] as const) {
      await answer(reopened.cloud, stage, false);
    }
    expect(setSelection.mock.calls).toEqual([["cloud_ok_speech", "1"]]);
    reopened.checkState();
  });
});

describe.each(["base", "assembled"])("locales: %s", (source) => {
  const BUNDLES = Object.fromEntries(LANGS.map((lang) => {
    const tree = source === "base" ? JSON.parse(readFileSync(join(LOCALES_DIR, `${lang}.json`), "utf8")) : bundles[lang];
    return [lang, flatten(tree)];
  })) as Record<Lang, Record<string, string>>;
  const en = BUNDLES.en;

  for (const lang of LANGS) {
    const b = BUNDLES[lang];

    describe(lang, () => {
      it("has exactly the keys of en, plural groups aside", () => {
        expect(plainKeys(b)).toEqual(plainKeys(en));
        expect(pluralBases(b)).toEqual(pluralBases(en));
      });

      it("has exactly the plural categories of its language", () => {
        const expected = new Intl.PluralRules(lang).resolvedOptions().pluralCategories.slice().sort();
        for (const base of pluralBases(en)) expect(categoriesOf(b, base), base).toEqual(expected);
      });

      it("has no empty values", () => {
        expect(Object.entries(b).filter(([, v]) => v.trim() === "").map(([k]) => k)).toEqual([]);
      });

      it("keeps interpolation placeholders and markup tags of en", () => {
        const bad: string[] = [];
        for (const [key, v] of Object.entries(b)) {
          const ref = isPlural(key) ? en[`${pluralBase(key)}_other`] : en[key];
          if (JSON.stringify(placeholders(v)) !== JSON.stringify(placeholders(ref))) bad.push(`${key}: placeholders`);
          if (JSON.stringify(tags(v)) !== JSON.stringify(tags(ref))) bad.push(`${key}: tags`);
        }
        expect(bad).toEqual([]);
      });
    });
  }

  for (const lang of LANGS.filter((l) => l !== "ru")) {
    it(`${lang} contains no Cyrillic`, () => {
      expect(Object.entries(BUNDLES[lang]).filter(([, v]) => CYRILLIC.test(foreignText(v))).map(([k]) => k)).toEqual([]);
    });
  }

  if (source === "assembled") it("keeps the exact provider names and shared Spanish and French spellings", () => {
    for (const lang of LANGS) {
      expect(BUNDLES[lang]).toMatchObject({
        "cloudTabs.openrouter": "OpenRouter", "cloudTabs.google": "Google Gemini",
        "cloudTabs.fal": "fal.ai", "cloudTabs.runware": "Runware",
      });
    }
    expect(BUNDLES.es["cloudTabs.error"]).toBe("Error");
    expect(BUNDLES.fr["oneInput.dialogue"]).toBe("Dialogue");
  });

  it("ru is written in Cyrillic", () => {
    const missing = Object.entries(BUNDLES.ru).filter(([k, v]) => !CYRILLIC.test(v) && !(SAME_AS_EN["*"].includes(k) || SAME_AS_EN.ru.includes(k)));
    expect(missing.map(([k]) => k)).toEqual([]);
  });

  it("the allowlist of identical-to-en values for all languages has no stale entries", () => {
    const stale = SAME_AS_EN["*"].filter((k) => !others.some((lang) => BUNDLES[lang][k] === (isPlural(k) ? en[k] ?? en[`${pluralBase(k)}_other`] : en[k])));
    expect(stale).toEqual([]);
  });

  for (const lang of others) {
    const allowed = new Set([...SAME_AS_EN["*"], ...SAME_AS_EN[lang]]);
    const refFor = (key: string) => (isPlural(key) ? en[key] ?? en[`${pluralBase(key)}_other`] : en[key]);

    it(`${lang} does not leave English text untranslated`, () => {
      const same = Object.entries(BUNDLES[lang]).filter(([k, v]) => v === refFor(k)).map(([k]) => k);
      expect(same.filter((k) => !allowed.has(k))).toEqual([]);
    });

    it(`${lang} allowlist of identical-to-en values has no stale entries`, () => {
      const same = new Set(Object.entries(BUNDLES[lang]).filter(([k, v]) => v === refFor(k)).map(([k]) => k));
      expect([...SAME_AS_EN[lang]].filter((k) => k in BUNDLES[lang] && !same.has(k))).toEqual([]);
    });
  }
});
