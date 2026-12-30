import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MAT3, type SpeechProject } from "../src/lib/speech";
import { api, BASE } from "../src/lib/api";
import { block, project as makeProject } from "./support/factories";

const engine = {
  id: "higgs", name: "Higgs".repeat(80), unavailable: "unavailable".repeat(50),
  languages: ["ru"], presets: [], seed_modes: ["fixed", "random"],
  params: [{ key: "temperature", min: 0, max: 2, step: 0.1, default: 1, kind: "float" }],
};
const matEngine = {
  ...engine, id: MAT3, name: "Mat", unavailable: null, clone: "timbre", streaming: true, max_chars: 6,
};
// VoicePicker needs language metadata, not application startup and its PUT /settings/ui-lang.
vi.mock("../src/lib/i18n", () => ({ DUB_LANGS: [{ code: "ru", name: "Русский" }, { code: "en", name: "English" }] }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(),
  useEngines: () => [engine, matEngine],
}));
vi.mock("../src/lib/voices", () => ({
  useVoices: () => ({ listing: { voices: [], broken: [] } }),
  recentVoices: () => [],
  prettyVoice: (name: string) => name,
}));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }) }));
vi.mock("../src/components/Hint", () => ({ default: () => null }));
vi.mock("../src/components/voices/VoiceLibrary", () => ({ default: () => null }));
vi.mock("../src/components/voices/VoiceRecorder", () => ({ default: () => null }));
vi.mock("../src/components/OpenRouterModelSelect", () => ({ default: () => null }));
vi.mock("../src/components/cloud/CloudModelPicker", () => ({ default: () => null }));
vi.mock("../src/components/cloud/CloudForm", () => ({ default: () => null }));
vi.mock("../src/components/GoogleTts", () => ({ default: () => null }));

type Props = {
  pid?: string;
  project: SpeechProject;
  onChange: (edit: (project: SpeechProject) => SpeechProject) => void;
  onClose: () => void;
};
const { default: ProjectSettings } = await vi.importActual<{ default: ComponentType<Props> }>(
  "../src/components/speech/ProjectSettings",
);

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("project settings in a constrained window", () => {
  let root: Root;
  let container: HTMLElement;
  let dialog: HTMLElement;
  let project: SpeechProject;
  const onClose = vi.fn();
  const onChange = vi.fn<Props["onChange"]>((edit) => { project = edit(structuredClone(project)); });

  beforeEach(async () => {
    vi.stubGlobal("fetch", vi.fn());
    onClose.mockClear();
    onChange.mockClear();
    project = {
      kind: "speech", version: 1, name: "Test", created: 0, cast: {}, chapters: [], dictionary: [],
      settings: {
        engine: engine.id, lang: "ru", voice: null, lang_voices: { en: "Voice".repeat(60) },
        params: { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "fixed", seed: 2147483647, max_tokens: 0, steps: 8, speed: 1 },
        pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
        qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false },
        auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25,
        lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true,
        level_pieces: true, cloud_model: "", cloud_voice: "", cloud_values: {},
      },
    };
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    await act(async () => { root.render(createElement(ProjectSettings, { project, onClose, onChange })); });
    dialog = container.querySelector<HTMLElement>('[role="dialog"]')!;
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
    container.remove();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("bounds the single scroll area by the fixed backdrop, from the title through loudness", () => {
    const backdrop = dialog.parentElement!;
    expect([...backdrop.classList]).toEqual(expect.arrayContaining(["fixed", "inset-0", "flex", "items-center", "justify-center"]));
    expect([...dialog.classList]).toEqual(expect.arrayContaining([
      "min-h-0", "min-w-0", "w-full", "max-w-[560px]", "max-h-[88%]", "overscroll-contain",
    ]));
    expect(container.querySelectorAll(".overflow-y-auto")).toHaveLength(1);
    const scroll = container.querySelector(".overflow-y-auto");
    expect(scroll).toBe(dialog);
    expect(dialog.getAttribute("aria-labelledby")).toBe("ps-title");
    expect(scroll!.querySelector("#ps-title")!.textContent).toBe("speech.settingsTitle");
    expect(scroll!.querySelector("select")!.selectedOptions[0].textContent).toContain(engine.name);
    expect(scroll!.querySelector('[role="alert"]')!.textContent).toBe(engine.unavailable);
    expect(scroll!.querySelector('[role="combobox"]')).not.toBeNull();
    const seed = scroll!.querySelector<HTMLInputElement>('input[max="2147483647"]')!;
    expect(seed.value).toBe("2147483647");
    expect(seed.closest(".flex-wrap")!.querySelector('[aria-label="speech.seedNew"]')).not.toBeNull();
    expect(scroll!.lastElementChild!.textContent).toContain("speech.loudness");
    expect(scroll!.lastElementChild!.querySelector("select")!.value).toBe("video");
  });

  it("waits for the project's saved voice before previewing inside the constrained dialog", async () => {
    project = makeProject([block("hidden", "skip", [], { hidden: true }), block("visible", " Привет мир ")]);
    project.settings.engine = MAT3;
    project.settings.params.mat3 = { gender: "female" };
    let saved = structuredClone(project);
    saved.settings.voice = "previous";
    const previewRequest = vi.fn();
    vi.mocked(fetch).mockImplementation(async (url, init) => {
      if (url === BASE + "/projects/book") {
        return Response.json(saved, { headers: { "x-project-rev": saved.settings.voice ? "1" : "2" } });
      }
      if (url === BASE + "/engines") return Response.json({ engines: [matEngine] });
      if (url === BASE + "/projects/book/dictionary/try") {
        previewRequest(init!.method, JSON.parse(String(init!.body)));
        return Response.json({ job_id: "preview" });
      }
      throw Error(String(url));
    });
    const watch = vi.spyOn(api, "watchJob").mockResolvedValue({ before: { file: "sample.wav" } });
    await act(async () => root.render(createElement(ProjectSettings, { pid: "book", project, onChange, onClose })));
    const preview = Array.from(dialog.querySelectorAll("button")).find(b => b.textContent === "voice.preview")!;
    expect(preview.closest(".overflow-y-auto")).toBe(dialog);
    expect(preview.closest("fieldset")!.querySelector('[role="combobox"]')).not.toBeNull();
    await act(async () => preview.click());
    expect(dialog.querySelector('[role="alert"]')!.textContent).toContain("mat3.wait");
    expect(previewRequest).not.toHaveBeenCalled();
    expect(watch).not.toHaveBeenCalled();
    saved = structuredClone(project);
    await act(async () => preview.click());
    expect(previewRequest).toHaveBeenCalledExactlyOnceWith("POST", expect.objectContaining({ phrase: "Привет", voice: null }));
    expect(watch).toHaveBeenCalledExactlyOnceWith("preview", expect.any(Function));
    expect(dialog.querySelector('[role="alert"]')).toBeNull();
    const audio = dialog.querySelector("audio")!;
    expect(audio.getAttribute("src")).toBe(BASE + "/projects/book/tries/sample.wav");
    expect(audio.classList.contains("w-full")).toBe(true);
    expect(onChange).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("passes edits at the bottom to onChange without closing", async () => {
    const loudness = dialog.lastElementChild!.querySelector("select")!;
    await act(async () => {
      loudness.value = "podcast";
      loudness.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(project.settings.loudness).toBe("podcast");
    expect(project.settings.params.seed).toBe(2147483647);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("closes on X, Escape and backdrop clicks but not inside clicks", () => {
    dialog.querySelector("h2")!.click();
    expect(onClose).not.toHaveBeenCalled();
    dialog.querySelector<HTMLButtonElement>('button[aria-label="a11y.close"]')!.click();
    expect(onClose).toHaveBeenCalledTimes(1);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(onClose).toHaveBeenCalledTimes(2);
    dialog.parentElement!.click();
    expect(onClose).toHaveBeenCalledTimes(3);
  });
});
