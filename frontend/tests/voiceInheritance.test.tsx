// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api, type VoiceEntry } from "../src/lib/api";
import { speechApi, voiceOf, type EngineCaps, type SpeechProject } from "../src/lib/speech";
import { block, project, settings, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({
  default: { language: "en", t: (key: string) => key },
  DUB_LANGS: ["ru", "de", "en"].map(code => ({ code, name: code })),
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/speech", async (original) => {
  const speech = await original<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: vi.fn() }));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));
vi.mock("@dnd-kit/sortable", async (original) => ({
  ...await original<typeof import("@dnd-kit/sortable")>(), useSortable: () => ({ transform: null }),
}));

const clone: EngineCaps = {
  id: "higgs", name: "Higgs", clone: "voice", needs_voice: false, ref_text_required: true,
  languages: ["ru", "de"], params: [], seed_modes: [], tag_format: "", tags: [], sentence_tags: [], glued_tags: [],
  direction: true, direction_presets_only: false, continuation: true, streaming: false, deterministic_seed: false,
  max_chars: 1000, reads: { stress: false, yo: false, phonemes: false, accent: false },
  presets: [], ref_max_secs: null, unavailable: null,
};

function entry(name: string, variantOf = "", variant = ""): VoiceEntry {
  return {
    name, audio: name + ".wav", size: 1024, transcript: "Hello", photo: null, original: true,
    card: {
      display: name, lang: "de", gender: "", age: "", tags: [], source: "pack", consent: "",
      favorite: false, kind: "clone", transcript_auto: false, cleaned: false, variant_of: variantOf, variant,
      license: "", rotate: false,
    },
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  const matchMedia = window.matchMedia.bind(window);
  vi.spyOn(window, "matchMedia").mockImplementation(query => {
    const media = matchMedia(query);
    if (query === "(min-width: 1280px)") Object.defineProperty(media, "matches", { value: true });
    return media;
  });
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(api, "voices").mockResolvedValue({ voices: [entry("main"), entry("soft", "main", "Soft"), entry("third")], broken: [] });
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [clone, {
    ...clone, id: "qwen3-tts", name: "Qwen",
    presets: [{ id: "A", name: "Alpha", gender: "female", native: "", description: "" }],
  }] });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function book(voice: string | null = null, lang = "de") {
  return project([
    block("a", "one", [], { voice, lang }),
    block("b", "next", [take(1)], { voice: "third", note: "keep" }),
  ], { settings: settings({ voice: "third", lang_voices: { de: "soft" } }), cast: { Анна: "main" } });
}

const panel = () => document.querySelector<HTMLElement>('aside[aria-label="speech.blockPanel"]')!;
const radios = () => Array.from(panel().querySelectorAll<HTMLButtonElement>(
  '[role="radiogroup"][aria-label="speech.voiceVariant"] [role="radio"]',
));
function selected(name: "main" | "soft" | null) {
  expect(radios().map(button => [button.textContent, button.getAttribute("aria-checked")])).toEqual([
    ["speech.variantBase", String(name === "main")], ["Soft", String(name === "soft")],
  ]);
}

const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(800); });

function editor(initial: SpeechProject) {
  const studio = createFakeStudio({ book: initial });
  const get = vi.mocked(speechApi.get).mockReset().mockImplementation(studio.speechApi.get);
  vi.mocked(speechApi.put).mockReset().mockImplementation(studio.speechApi.put);
  const ui = () => <ProjectEditor pid="book" onBack={vi.fn()} />;
  async function open(expected: SpeechProject) {
    const before = get.mock.calls.length;
    const view = await mount(ui());
    expect(get).toHaveBeenCalledTimes(before + 1);
    const read = await get.mock.results[before].value;
    expect(read).toEqual(expected);
    await act(async () => document.querySelector<HTMLButtonElement>('#block-a [aria-label="speech.blockPanel"]')!.click());
    return { ...view, read };
  }
  let writes = 0;
  async function saved(expected: SpeechProject) {
    await settle();
    const puts = studio.calls.filter(call => call.method === "put");
    expect(puts).toHaveLength(++writes);
    expect(puts[writes - 1].project).toEqual(expected);
  }
  return { open, saved, ui, studio };
}

it("persists the base over a language variant, undoes, redoes and restores inheritance across reads", async () => {
  const { open, saved, ui, studio } = editor(book());
  const first = await open(book());
  selected("soft");
  act(() => radios()[1].focus());
  await first.rerender(ui());
  await settle();
  expect(studio.calls.map(call => call.method)).toEqual(["get"]);
  expect(fetch).not.toHaveBeenCalled();
  act(() => radios()[0].click());
  selected("main");
  await saved(book("main"));
  await act(async () => document.querySelector<HTMLButtonElement>('[aria-label="speech.undo"]')!.click());
  selected("soft");
  await saved(book());
  await act(async () => document.querySelector<HTMLButtonElement>('[aria-label="speech.redo"]')!.click());
  selected("main");
  await saved(book("main"));
  await first.unmount();

  const second = await open(book("main"));
  selected("main");
  act(() => {
    radios()[0].focus();
    radios()[0].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
  });
  selected("soft");
  expect(document.activeElement).toBe(radios()[1]);
  await saved(book());
  await second.unmount();

  const { read } = await open(book());
  expect(voiceOf(read, read.chapters[0].blocks[0])).toBe("soft");
  selected("soft");
  const language = panel().querySelector<HTMLSelectElement>('[aria-label="speech.blockLang"]')!;
  act(() => {
    language.value = "ru";
    language.dispatchEvent(new Event("change", { bubbles: true }));
  });
  selected("main");
  await saved(book(null, "ru"));
});

it("keeps explicit main when reselected over German soft inheritance", async () => {
  const explicit = book("main");
  const { open, studio } = editor(explicit);
  const first = await open(explicit);
  selected("main");
  act(() => radios()[0].click());
  selected("main");
  await settle();
  await first.unmount();
  for (const call of studio.calls) {
    if (call.method === "put") expect(call.project).toEqual(explicit);
  }
  await open(explicit);
  selected("main");
});

it("persists soft over the same-language role and clears it when main is selected again", async () => {
  const inherited = book(null, "ru");
  const explicit = book("soft", "ru");
  const { open, saved } = editor(inherited);
  const first = await open(inherited);
  selected("main");
  act(() => radios()[1].click());
  selected("soft");
  await saved(explicit);
  await first.unmount();

  const second = await open(explicit);
  selected("soft");
  act(() => radios()[0].click());
  selected("main");
  await saved(inherited);
  await second.unmount();

  const { read } = await open(inherited);
  expect(voiceOf(read, read.chapters[0].blocks[0])).toBe("main");
  selected("main");
});

it.each([
  ["ru", "main"], ["", "main"], ["unknown", "main"], ["xx", "soft"], ["auto", "soft"], ["auto", "main"], ["en", "main"],
] as const)("clears the override for language '%s' inheriting %s", async (lang, inherited) => {
  const initial = book(inherited === "main" ? "soft" : "main", lang);
  initial.settings.lang_voices = { ru: "soft", xx: "soft", auto: "soft" };
  if (lang === "auto" && inherited === "main") delete initial.settings.lang_voices.auto;
  const { open, saved } = editor(initial);
  await open(initial);
  selected(inherited === "main" ? "soft" : "main");
  act(() => radios()[inherited === "main" ? 0 : 1].click());
  selected(inherited);
  initial.chapters[0].blocks[0].voice = null;
  await saved(initial);
});

it.each(["main", null])("uses project voice %s without a role or language assignment", async voice => {
  const initial = book();
  initial.cast = {};
  initial.settings = settings({ voice });
  delete initial.settings.lang_voices;
  delete initial.chapters[0].blocks[0].lang;
  const { open, studio } = editor(initial);
  await open(initial);
  if (voice) selected("main");
  else {
    expect(radios()).toHaveLength(0);
    expect(panel().querySelector('[role="status"]')!.textContent).toContain("speech.baseVoice");
  }
  await settle();
  expect(studio.calls.map(call => call.method)).toEqual(["get"]);
});

it("one voice masks the override without rewriting it or the assignments", async () => {
  const { open, saved } = editor(book("main"));
  await open(book("main"));
  selected("main");
  const toggle = document.querySelector<HTMLInputElement>('#speech-cast input[type="checkbox"]')!;
  act(() => toggle.click());
  expect(radios()).toHaveLength(0);
  expect(panel().querySelector('[role="status"]')!.textContent).toContain("speech.libraryClone: third");
  const single = book("main");
  single.settings.one_voice = true;
  await saved(single);
  act(() => toggle.click());
  selected("main");
  await saved(book("main"));
});

it.each([true, false])("preserves a saved reference (active: %s)", async active => {
  const initial = book(active ? "main" : "A");
  const line = initial.chapters[0].blocks[0];
  line.own_ref = { file: "saved.wav", text: "one", whole: true };
  if (!active) line.engine = "qwen3-tts";
  const { open, saved } = editor(initial);
  await open(initial);
  const status = panel().querySelector('[role="status"]')!;
  expect(status.textContent).toContain(active ? "speech.blockRefPriority" : "speech.blockRefInactive");
  expect(status.textContent).toContain(active ? "saved.wav" : "Alpha");
  if (active) {
    selected(null);
    act(() => radios()[1].click());
    selected(null);
    line.voice = null;
  } else {
    expect(radios()).toHaveLength(0);
    act(() => document.querySelector<HTMLInputElement>('#speech-cast input[type="checkbox"]')!.click());
    initial.settings.one_voice = true;
  }
  await saved(initial);
});
