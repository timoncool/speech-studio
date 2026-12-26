import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import VoiceVariants from "../src/components/speech/VoiceVariants";
import type { VoiceEntry } from "../src/lib/api";
import { targetReferenceLanguage } from "../src/lib/voices";

vi.mock("react-i18next", async (original) => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));

const voice = (name: string, lang: string, parent = "", transcript: string | null = "Speech"): VoiceEntry => ({
  name, audio: "", size: 0, transcript, photo: null, original: false,
  card: {
    gender: "", age: "", lang, tags: [], source: "", consent: "", favorite: false, kind: "clone",
    transcript_auto: false, cleaned: false, variant_of: parent, variant: name, license: "", rotate: false,
  },
});
const base = voice("Narrator", "en");
const russian = voice("Russian rendition", "ru", base.name);
const chinese = voice("Chinese rendition", "zho", base.name);
const untagged = voice("Untagged rendition", "", base.name, null);

function controls(blockLanguage: string, projectLanguage: string, selected = base.name, hasOwnReference = false) {
  const root = document.createElement("div");
  root.innerHTML = renderToStaticMarkup(createElement(VoiceVariants, {
    choices: { baseName: base.name, base, inherited: base.name, list: [russian, chinese, untagged] },
    voice: selected,
    language: targetReferenceLanguage(blockLanguage, projectLanguage),
    onSelect: vi.fn(),
    hasOwnReference,
    needsTranscript: true,
  }));
  return {
    root,
    quick: [...root.querySelectorAll("button")].filter(button => !button.closest("details")),
    alternates: root.querySelector("details"),
  };
}

describe("reference choices in the block panel", () => {
  it("prefers the block language even when the project and interface languages differ", () => {
    const { quick, alternates } = controls("zh-Hant", "ru");
    expect(quick.map(button => button.textContent)).toEqual(["speech.variantBase· EN", "Chinese rendition· ZH"]);
    expect(alternates?.open).toBe(false);
    expect(alternates?.textContent).toContain("Russian rendition");
    expect([...alternates!.querySelectorAll("button")].find(button => button.textContent?.includes(untagged.name))?.disabled).toBe(true);
  });

  it("preserves an existing cross-language choice and shows its mismatch", () => {
    const { quick, root } = controls("", "zh", russian.name);
    expect(quick.find(button => button.textContent?.includes(russian.name))?.getAttribute("aria-pressed")).toBe("true");
    expect(root.textContent).toContain("speech.referenceLanguageMismatch");
  });

  it("asks for an explicit text language in automatic mode", () => {
    const { quick, root } = controls("", "auto");
    expect(quick).toHaveLength(1);
    expect(root.textContent).toContain("speech.referenceLanguageAuto");
  });

  it("keeps per-block recordings in control of synthesis", () => {
    const { quick, alternates, root } = controls("zh", "ru", base.name, true);
    expect(quick.every(button => button.disabled)).toBe(true);
    expect(alternates).toBeNull();
    expect(root.textContent).toContain("hint.voiceVariantOwnReference");
  });
});
