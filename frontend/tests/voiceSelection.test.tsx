// @vitest-environment happy-dom
import { act } from "react";
import { createInstance, type ParseKeys, type TypeOptions } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterAll, beforeEach, describe, expect, expectTypeOf, it, onTestFinished, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr031voice";
import type {} from "../src/locales/additions/pr054";
import pr031voice from "../src/locales/additions/pr031voice.json";
import { bundles, type LocaleAdditions } from "../src/locales/additions";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";
import { api, type VoiceEntry, type VoiceListing } from "../src/lib/api";
import { useEngines } from "../src/lib/engines";
import { VOICES_CHANGED } from "../src/lib/mcpBridge";
import { ActingContext, type ActingScope } from "../src/lib/performance/editor";
import { engineOf, voiceOf, type Block, type EngineCaps, type SpeechProject } from "../src/lib/speech";
import { block, project, settings } from "./support/factories";
import { mount } from "./support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected HTTP request"); }));
});
afterAll(() => { vi.unstubAllGlobals(); });
vi.mock("../src/lib/api", () => ({ api: { voices: vi.fn() }, BASE: "" }));
vi.mock("../src/lib/engines", async (original) => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: vi.fn(),
}));
vi.mock("../src/lib/i18n", () => ({ DUB_LANGS: ["ru", "de", "en"].map(code => ({ code, name: code })) }));
vi.mock("../src/components/speech/PrepareView", () => ({ default: () => null }));
vi.mock("../src/components/voices/VoiceRecorder", () => ({ default: () => null }));

const languages = ["en", "ru", "zh", "es", "pt", "fr"] as const;
const keys = ["blockRefPriority", "blockRefInactive", "voiceLanguageMismatch", "voiceTranscriptRequired"] as const;
type VoicePath = `speech.${typeof keys[number]}`;

function checkTranslations(pack: typeof pr031voice) {
  for (const lang of languages) {
    const assembled = bundles[lang].speech as Record<string, string>;
    for (const key of keys) {
      const value = pack[lang].speech[key];
      expect(value, `${lang}.speech.${key}`).toBeTypeOf("string");
      expect(value.trim()).not.toBe("");
      expect(value).not.toBe(key);
      expect(value).not.toBe(`speech.${key}`);
      if (lang !== "en") expect(value).not.toBe(pack.en.speech[key]);
      const names = [...value.matchAll(/{{\s*(\w+)\s*}}/g)].map(match => match[1]).sort();
      expect(names).toEqual(key === "voiceLanguageMismatch" ? ["lang", "voiceLang"] : []);
      expect(assembled[key]).toBe(value);
    }
  }
}

it("registers all four typed speech paths in six bundles", () => {
  expectTypeOf<LocaleAdditions["pr031voice"]>().toEqualTypeOf<typeof pr031voice.en>();
  expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
  expectTypeOf<VoicePath>().toExtend<ParseKeys>();
  expectTypeOf<"speech.blockRefUnknown">().not.toExtend<ParseKeys>();
  checkTranslations(pr031voice);
});

it("detects a missing French translation without English fallback", () => {
  const incomplete = structuredClone(pr031voice);
  Reflect.deleteProperty(incomplete.fr.speech, "blockRefPriority");
  expect(() => checkTranslations(incomplete)).toThrow("fr.speech.blockRefPriority");
});

const i18n = createInstance();
await i18n.init({ lng: "en", fallbackLng: false, defaultNS: "t", resources: { en: { t: bundles.en } } });
const messages = pr031voice.en.speech;
const clone: EngineCaps = {
  id: "higgs", name: "Higgs", clone: "voice", needs_voice: false, ref_text_required: true,
  languages: ["ru", "de"], params: [], seed_modes: [], tag_format: "", tags: [], sentence_tags: [], glued_tags: [],
  direction: true, direction_presets_only: false, continuation: true, streaming: false, deterministic_seed: false,
  max_chars: 1000, reads: { stress: false, yo: false, phonemes: false, accent: false },
  presets: [], ref_max_secs: null, unavailable: null,
};
const hybrid: EngineCaps = {
  ...clone, id: "qwen3-tts", name: "Qwen", presets: [
    { id: "A", name: "Alpha", gender: "female", native: "", description: "" },
    { id: "B", name: "Beta", gender: "male", native: "", description: "" },
  ],
};
const presets = { ...hybrid, id: "supertonic", name: "Supertonic", clone: "none" };
const cloud = { ...clone, id: "google", name: "Google" };
const engines = [clone, hybrid, presets, cloud];
const own = { file: "saved.wav", text: "  ", whole: true };
const variants = { base: "main", inherited: "main", list: [{ name: "soft", variant: "Soft" }] };

function entry(name: string, lang: string, transcript: string | null): VoiceEntry {
  return {
    name, audio: "", size: 1, transcript, photo: null, original: true,
    card: {
      display: `Reader ${name}`, lang, gender: "", age: "", tags: [], source: "pack", consent: "",
      favorite: false, kind: "clone", transcript_auto: false, cleaned: false, variant_of: "", variant: "",
      license: "", rotate: false,
    },
  };
}
const listing = { voices: [entry("main", "ru", "hello"), entry("soft", "de", null)], broken: [] };
beforeEach(() => {
  vi.mocked(useEngines).mockReturnValue(engines);
  vi.mocked(api.voices).mockReset().mockResolvedValue(listing);
});

function editor(overrides: Partial<Block>, book: SpeechProject = project([])) {
  const line = block("a", "one", [], overrides);
  const a: BlockActions = {
    patch: vi.fn((change: Partial<Block>) => { Object.assign(line, change); }),
    setText: vi.fn(), setExpression: vi.fn(), split: vi.fn(), mergeNext: vi.fn(), insertAfter: vi.fn(), move: vi.fn(),
    remove: vi.fn(), synth: vi.fn(), cancel: vi.fn(), play: vi.fn(), ab: vi.fn(), playFrom: vi.fn(),
    select: vi.fn(), stress: vi.fn(), pick: vi.fn(), panel: vi.fn(), focus: vi.fn(), release: vi.fn(),
    ownRef: vi.fn<BlockActions["ownRef"]>(), compare: vi.fn(), fragment: vi.fn(), menu: vi.fn(),
  };
  const render = (side: HTMLElement | null = null) => (
    <I18nextProvider i18n={i18n}>
      <BlockRow pid="p" index={0} a={a} block={line} simple open side={side}
        engine={engineOf(book, line)} projectEngine={book.settings.engine} projectLang={book.settings.lang}
        speakerEngine={book.cast_engines?.[line.speaker] ?? null} voice={voiceOf(book, line)}
        selected={false} selecting={false} stressing={false} doubts={[]} state="pending" rendering={false}
        playing={false} playingTake={null} inheritedParams={book.settings.params} variants={variants} tint="blue" />
    </I18nextProvider>
  );
  return { a, line, render };
}

const status = (root: HTMLElement) => root.querySelector('[role="status"]')?.textContent;
const picker = (root: HTMLElement) => root.querySelector<HTMLInputElement>('[role="combobox"]')!;
const checked = '[role="radio"][aria-checked="true"]';
async function reload(voices: VoiceEntry[]) {
  vi.mocked(api.voices).mockResolvedValue({ voices, broken: [] });
  await act(async () => { window.dispatchEvent(new CustomEvent(VOICES_CHANGED)); });
}

describe("block voice selection", () => {
  it("binds the row and its portaled panel to the project's stable role by block ID, never by speaker or voice", async () => {
    const side = document.body.appendChild(document.createElement("aside"));
    onTestFinished(() => side.remove());
    const { render, line, a } = editor({ speaker: "Reader", voice: "main" });
    const scopes = new Map<string, ActingScope>([
      ["a", { role: "role-17", source: "inherit", linkedTakes: [], actions: [] }],
      ["b", { role: "role-42", source: "inherit", linkedTakes: [], actions: [] }],
    ]);
    const view = (pid: string) => (
      <ActingContext.Provider value={{ pid, revision: 7, scopes }}>{render(side)}</ActingContext.Provider>
    );
    const { container, rerender } = await mount(view("p"));
    const binding = () => [container.querySelector("li"), side.firstElementChild].map(element =>
      [element?.getAttribute("data-block-id"), element?.getAttribute("data-role-id")]);
    expect(binding()).toEqual([["a", "role-17"], ["a", "role-17"]]);
    line.speaker = "Renamed";
    line.voice = "soft";
    await rerender(view("p"));
    expect(binding()).toEqual([["a", "role-17"], ["a", "role-17"]]);
    line.id = "b";
    await rerender(view("p"));
    expect(binding()).toEqual([["b", "role-42"], ["b", "role-42"]]);
    await rerender(view("another-project"));
    expect(binding()).toEqual([["b", null], ["b", null]]);
    line.id = "unknown";
    await rerender(view("p"));
    expect(binding()).toEqual([["unknown", null], ["unknown", null]]);
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("uses the linked previous line instead of diagnosing the saved reference or library variant", async () => {
    const { render, line, a } = editor({
      voice: "soft", own_ref: own, match_previous: { source: "previous", target: "a", baseline_wpm: null },
    });
    const { container, rerender } = await mount(render());
    expect(status(container)).toContain(i18n.t("directorPreviousUi.linked"));
    expect(status(container)).toContain(messages.blockRefInactive);
    expect(status(container)).not.toContain(messages.blockRefPriority);
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    line.own_ref = null;
    await rerender(render());
    expect(status(container)).toContain(i18n.t("directorPreviousUi.linked"));
    expect(status(container)).not.toContain("Reader soft");
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    expect(container.querySelector(checked)).toBeNull();
    delete line.match_previous;
    await rerender(render());
    expect(status(container)).toContain("Reader soft");
    expect(status(container)).toContain(messages.voiceTranscriptRequired);
    expect(line.voice).toBe("soft");
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("offers only one selected option if a library name collides with a preset, restoring the clone on another engine", async () => {
    vi.mocked(api.voices).mockResolvedValue({ voices: [entry("B", "de", null)], broken: [] });
    const { render, line, a } = editor({ engine: hybrid.id, voice: "B" });
    const { container, rerender } = await mount(render());
    const input = picker(container);
    await act(async () => input.focus());
    const options = document.body.querySelectorAll('[role="option"][aria-selected="true"]');
    expect(options).toHaveLength(1);
    expect(options[0].textContent).toContain("Beta");
    await act(async () => input.blur());
    line.engine = clone.id;
    await rerender(render());
    expect(picker(container).value).toContain("Reader B");
    expect(status(container)).toContain("Reader B");
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("chooses a variant with arrows and returns to inheritance without selecting the row", async () => {
    const { a, render, line } = editor({}, project([], { cast: { Анна: "main" } }));
    const { container, rerender } = await mount(render());
    const group = container.querySelector('[role="radiogroup"][aria-label="Voice variant"]')!;
    const [base, soft] = group.querySelectorAll<HTMLButtonElement>('[role="radio"]');
    expect(group.querySelector(checked)).toBe(base);
    expect(base.tabIndex).toBe(0);
    expect(soft.tabIndex).toBe(-1);
    await act(async () => {
      base.focus();
      base.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
    });
    await rerender(render());
    expect(document.activeElement).toBe(soft);
    expect(group.querySelector(checked)).toBe(soft);
    expect(line.voice).toBe("soft");
    await act(async () => base.click());
    await rerender(render());
    expect(a.patch).toHaveBeenCalledTimes(2);
    expect(a.patch).toHaveBeenLastCalledWith({ voice: null });
    expect(group.querySelector(checked)).toBe(base);
    expect(a.select).not.toHaveBeenCalled();
  });

  it("uses language, cast and project inheritance and restores overrides after one_voice", async () => {
    const book = project([], { settings: settings({ voice: "main", lang_voices: { de: "soft" } }), cast: { Анна: "B" }, cast_engines: { Анна: hybrid.id } });
    const { line, render, a } = editor({ lang: "de" }, book);
    const { container, rerender } = await mount(render());
    expect(picker(container).value).toBe(i18n.t("speech.voiceAsCast"));
    expect(status(container)).toContain("Reader soft");
    line.lang = "ru";
    await rerender(render());
    expect(status(container)).toContain("Beta");
    line.speaker = "Other";
    await rerender(render());
    expect(status(container)).toContain("Reader main");
    Object.assign(line, { speaker: "Анна", voice: "A", engine: presets.id, lang: "de" });
    await rerender(render());
    expect(status(container)).toContain("Alpha");
    const saved = structuredClone({ line, book });
    book.settings.one_voice = true;
    await rerender(render());
    expect(status(container)).toContain("Reader main");
    expect(status(container)).toContain("DE");
    expect(line).toEqual(saved.line);
    book.settings.one_voice = false;
    await rerender(render());
    expect(status(container)).toContain("Alpha");
    expect({ line, book }).toEqual(saved);
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("warns on RU vs DE, not on matching, automatic or unknown languages; keeps cross-language options", async () => {
    const { line, render, a } = editor({ voice: "soft" });
    const { container, rerender } = await mount(render());
    const warning = i18n.t("speech.voiceLanguageMismatch", { lang: "RU", voiceLang: "DE" });
    expect(status(container)).toContain(warning);
    const input = picker(container);
    await act(async () => input.focus());
    const selected = document.body.querySelector('[role="option"][aria-selected="true"]')!;
    expect(selected.textContent).toContain("Reader soft");
    expect(selected.getAttribute("aria-disabled")).toBeNull();
    await act(async () => { input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    expect(document.body.querySelector('[role="listbox"]')).toBeNull();
    expect(document.activeElement).toBe(input);
    const select = container.querySelector<HTMLSelectElement>('select[aria-label="Block language"]')!;
    await act(async () => { select.value = "de"; select.dispatchEvent(new Event("change", { bubbles: true })); });
    await rerender(render());
    expect(a.patch).toHaveBeenCalledWith({ lang: "de" });
    for (const lang of ["de", "auto", "xx"]) {
      line.lang = lang;
      await rerender(render());
      expect(select.value).toBe(lang);
      expect(status(container)).toContain(lang === "auto" ? i18n.t("speech.langAuto") : lang.toUpperCase());
      expect(status(container)).not.toContain("but the voice language");
    }
    line.lang = "";
    await rerender(render());
    expect(status(container)).toContain(warning);
    await reload([entry("soft", "xx", null)]);
    expect(status(container)).not.toContain("but the voice language");
    expect(line.voice).toBe("soft");
    expect(a.patch).toHaveBeenCalledTimes(1);
  });

  it("distinguishes loading, deletion and reload from an empty or restored transcript", async () => {
    let resolve!: (value: VoiceListing) => void;
    vi.mocked(api.voices).mockReturnValue(new Promise<VoiceListing>(done => { resolve = done; }));
    const { line, render, a } = editor({ engine: hybrid.id, voice: "soft" });
    const { container } = await mount(render());
    const missing = i18n.t("speech.voiceMissing", { name: "soft" });
    expect(status(container)).toContain(i18n.t("talk.voiceLoading"));
    expect(picker(container).value).not.toContain(missing);
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    await act(async () => resolve(listing));
    expect(status(container)).toContain(messages.voiceTranscriptRequired);
    expect(container.querySelector<HTMLButtonElement>('button[aria-label="Voice the block"]')?.disabled).toBe(false);
    await reload([]);
    expect(picker(container).value).toBe(missing);
    expect(status(container)).toContain(missing);
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    await reload([entry("soft", "de", " ")]);
    expect(status(container)).toContain(messages.voiceTranscriptRequired);
    await reload([entry("soft", "de", "Hallo")]);
    expect(status(container)).toContain("Reader soft");
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    expect(a.patch).not.toHaveBeenCalled();
    expect(line.voice).toBe("soft");
  });

  it("waits for engine capabilities before diagnosing even with an empty listing", async () => {
    vi.mocked(useEngines).mockReturnValue(null);
    vi.mocked(api.voices).mockResolvedValue({ voices: [], broken: [] });
    const { render, a } = editor({ own_ref: own, voice: "soft" });
    const { container, rerender } = await mount(render());
    expect(picker(container).value).toBe("soft");
    expect(status(container)).not.toContain(messages.blockRefPriority);
    expect(status(container)).not.toContain(messages.blockRefInactive);
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    vi.mocked(useEngines).mockReturnValue(engines);
    await rerender(render());
    expect(status(container)).toContain(messages.blockRefPriority);
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("uses only the active reference text, even when changing the hidden variant", async () => {
    const { line, render, a } = editor({ engine: hybrid.id, voice: "soft", own_ref: { ...own, text: "One" } }, project([], { cast: { Анна: "main" } }));
    const { container, rerender } = await mount(render());
    expect(status(container)).toContain(messages.blockRefPriority);
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    expect(status(container)).not.toContain("but the voice language");
    expect(container.querySelector(checked)).toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>('[role="radio"]')!.click());
    await rerender(render());
    expect(a.patch).toHaveBeenCalledWith({ voice: null });
    expect(status(container)).toContain(own.file);
    expect(container.querySelector(checked)).toBeNull();
    line.own_ref!.text = " ";
    await rerender(render());
    expect(status(container)).toContain(messages.voiceTranscriptRequired);
    vi.mocked(useEngines).mockReturnValue([{ ...hybrid, ref_text_required: false }]);
    await rerender(render());
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    expect(a.patch).toHaveBeenCalledTimes(1);
  });

  it.each([
    { scenario: "explicit preset on a cloning engine", engine: hybrid.id, voice: "B", expected: "Beta" },
    { scenario: "first preset by default", engine: hybrid.id, voice: null, expected: "Alpha" },
    { scenario: "cloud project settings", engine: cloud.id, voice: "soft", expected: i18n.t("speech.cloudVoiceDefault") },
  ])("keeps a saved reference inactive for $scenario and restores it for a clone", async ({ engine, voice, expected }) => {
    const { line, render, a } = editor({ engine, voice, own_ref: own });
    const { container, rerender } = await mount(render());
    const calls = vi.mocked(api.voices).mock.calls.length;
    expect(status(container)).toContain(expected);
    expect(status(container)).toContain(messages.blockRefInactive);
    expect(status(container)).not.toContain(messages.blockRefPriority);
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    expect(status(container)).not.toContain("Reader soft");
    expect(container.querySelector(checked)).toBeNull();
    expect(line.own_ref).toEqual(own);
    expect(line.voice).toBe(voice);
    expect(a.patch).not.toHaveBeenCalled();
    line.engine = clone.id;
    line.voice = "soft";
    await rerender(render());
    expect(status(container)).toContain(own.file);
    expect(status(container)).toContain(messages.blockRefPriority);
    expect(status(container)).toContain(messages.voiceTranscriptRequired);
    expect(status(container)).not.toContain(messages.blockRefInactive);
    expect(line.own_ref).toEqual(own);
    expect(api.voices).toHaveBeenCalledTimes(calls);
    expect(a.ownRef).not.toHaveBeenCalled();
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("ignores an empty reference file and follows an inherited preset", async () => {
    const { line, render, a } = editor({ engine: hybrid.id, own_ref: { ...own, file: "" } }, project([], { cast: { Анна: "B" } }));
    const { container, rerender } = await mount(render());
    expect(status(container)).toContain("Beta");
    line.voice = "main";
    await rerender(render());
    expect(status(container)).toContain("Reader main");
    expect(status(container)).not.toContain(messages.blockRefPriority);
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("uses the preset rather than a same-name library entry after a reload", async () => {
    const { render, a } = editor({ engine: hybrid.id, voice: "B" });
    const { container } = await mount(render());
    await reload([entry("B", "de", null)]);
    expect(status(container)).toContain("Beta");
    expect(status(container)).not.toContain("Reader B");
    expect(status(container)).not.toContain("but the voice language");
    expect(status(container)).not.toContain(messages.voiceTranscriptRequired);
    await reload([]);
    expect(status(container)).toContain("Beta");
    expect(picker(container).value).toContain("Beta");
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("does not bypass needs_voice with the saved reference or a default preset", async () => {
    vi.mocked(useEngines).mockReturnValue([{ ...hybrid, needs_voice: true }]);
    const { render, a } = editor({ engine: hybrid.id, own_ref: own });
    const { container } = await mount(render());
    expect(status(container)).toContain(i18n.t("speech.pickVoice"));
    expect(status(container)).not.toContain("Alpha");
    expect(status(container)).not.toContain(messages.blockRefPriority);
    expect(a.patch).not.toHaveBeenCalled();
  });

  it("preserves an incompatible library voice on engine change and a preset on return to inheritance", async () => {
    const { render, a, line } = editor({ voice: "soft", own_ref: own });
    const { container, rerender } = await mount(render());
    const select = container.querySelector<HTMLSelectElement>('select[aria-label="Block engine"]')!;
    await act(async () => { select.value = presets.id; select.dispatchEvent(new Event("change", { bubbles: true })); });
    await rerender(render());
    expect(a.patch).toHaveBeenLastCalledWith({ engine: presets.id });
    expect(status(container)).toContain(i18n.t("speech.voiceNotPreset", { name: "soft" }));
    expect(status(container)).not.toContain("Alpha");
    expect(status(container)).not.toContain(messages.blockRefPriority);
    line.voice = "B";
    await rerender(render());
    await act(async () => { select.value = ""; select.dispatchEvent(new Event("change", { bubbles: true })); });
    await rerender(render());
    expect(a.patch).toHaveBeenLastCalledWith({ engine: null });
    expect(line.voice).toBe("B");
    expect(line.own_ref).toEqual(own);
  });
});
