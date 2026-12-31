// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api } from "../src/lib/api";
import { speechApi, type EngineCaps } from "../src/lib/speech";
import { block, project, settings } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({
  default: { language: "en", t: (key: string) => key },
  DUB_LANGS: [{ code: "ru", name: "Russian" }],
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, string>) =>
      [key, values?.voice, values?.n, values?.speaker].filter(Boolean).join(" "),
    i18n: { language: "en" },
  }),
}));
vi.mock("../src/lib/speech", async original => {
  const speech = await original<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: vi.fn() }));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));
vi.mock("@dnd-kit/sortable", async original => ({
  ...await original<typeof import("@dnd-kit/sortable")>(), useSortable: () => ({ transform: null }),
}));

const roles = Array.from({ length: 10 }, (_, index) => "LongName".repeat(10) + index);
const caps: EngineCaps = {
  id: "higgs", name: "Higgs", clone: "voice", needs_voice: false, ref_text_required: true,
  languages: ["ru"], seed_modes: [], tag_format: "", tags: [], sentence_tags: [], glued_tags: [],
  params: [{ key: "temperature", kind: "float", min: 0, max: 2, step: 0.1, default: 1 }],
  direction: true, direction_presets_only: false, continuation: true, streaming: false, deterministic_seed: false,
  max_chars: 1000, reads: { stress: false, yo: false, phonemes: false, accent: false },
  presets: [], ref_max_secs: null, unavailable: null,
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(api, "voices").mockResolvedValue({ voices: [], broken: [] });
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [caps] });
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function openEditor() {
  const book = project([
    ...roles.map((speaker, i) => block("line" + i, "text", [], { speaker })),
    block("custom", "custom", [], { speaker: roles[1], voice: "local" }),
    block("silent", "hidden", [], { speaker: roles[1], hidden: true }),
  ], { settings: settings({ voice: "defaultVoice" }), cast: { [roles[1]]: "roleVoice" } });
  const studio = createFakeStudio({ book, other: book });
  vi.mocked(speechApi.get).mockReset().mockImplementation(studio.speechApi.get);
  vi.mocked(speechApi.put).mockReset().mockImplementation(studio.speechApi.put);
  return { studio, ...await mount(<ProjectEditor pid="book" onBack={vi.fn()} />) };
}

const rows = () => Array.from(document.querySelectorAll<HTMLButtonElement>("#speech-cast li > button[aria-expanded]"));
const click = (element: HTMLElement) => act(async () => element.click());
const save = () => act(async () => { await vi.advanceTimersByTimeAsync(900); });

it("opens only the second role, keeps overrides visible and saves sampling through one-voice mode", async () => {
  const { studio } = await openEditor();
  expect(rows()).toHaveLength(10);
  expect(rows()[0].textContent).toContain("uxcast.inherited defaultVoice");
  expect(rows()[1].textContent).toContain("speech.castBlocks 2");
  expect(rows()[1].textContent).toContain("uxcast.overrides 1");
  rows()[0].focus();
  await act(async () => {
    rows()[0].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  });
  expect(document.activeElement).toBe(rows()[1]);
  await click(rows()[1]);
  expect(document.querySelectorAll('#speech-cast [aria-label^="speech.voiceFxFor"]')).toHaveLength(1);
  expect(document.querySelector('[aria-label="speech.voiceFxFor ' + roles[1] + '"]')).toBeTruthy();
  await save();
  expect(speechApi.put).not.toHaveBeenCalled();
  const toggle = document.querySelector<HTMLInputElement>('#speech-cast input[type="checkbox"]')!;
  const sampling = document.querySelector<HTMLInputElement>('#speech-cast li input[type="checkbox"]')!;
  await click(sampling);
  await click(toggle);
  expect(sampling.disabled).toBe(true);
  expect(rows()[1].textContent).toContain("uxcast.inherited defaultVoice");
  expect(rows()[1].textContent).toContain("uxcast.saved 1");
  await click(toggle);
  expect(rows()[1].textContent).toContain("roleVoice");
  await click(rows()[2]);
  expect(rows()[1].getAttribute("aria-expanded")).toBe("false");
  await save();
  const saved = await studio.speechApi.get("book");
  expect(saved.cast_params?.[roles[1]]?.temperature).toBe(1);
  expect(saved.cast).toEqual({ [roles[1]]: "roleVoice" });
  expect(saved.chapters[0].blocks[10].voice).toBe("local");
});

it("tracks rename and addition, clears removed roles on undo and resets across projects", async () => {
  const { rerender } = await openEditor();
  async function submit(role: string, name: string) {
    await click(document.querySelector<HTMLButtonElement>('[data-cast-action="' + role + '"]')!);
    const input = document.activeElement as HTMLInputElement;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, name);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    await save();
    expect(document.activeElement).toBe(document.querySelector('[data-cast-action="' + name + '"]'));
  }
  await click(rows()[1]);
  await submit(roles[1], "Reader");
  expect(rows()[1].textContent).toContain("Reader");
  expect(rows()[1].getAttribute("aria-expanded")).toBe("true");
  await submit("", "Extra");
  expect(rows()[10].getAttribute("aria-expanded")).toBe("true");
  await click(document.querySelector<HTMLButtonElement>('[aria-label="speech.undo"]')!);
  expect(rows()).toHaveLength(10);
  expect(rows().every(row => row.getAttribute("aria-expanded") === "false")).toBe(true);
  await click(rows()[0]);
  await rerender(<ProjectEditor pid="other" onBack={vi.fn()} />);
  expect(rows()[0].getAttribute("aria-expanded")).toBe("false");
});
