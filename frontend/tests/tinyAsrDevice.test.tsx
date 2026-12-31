import { act, createRef } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import FieldDictation from "../src/components/FieldDictation";
import { api, BASE, type Capabilities } from "../src/lib/api";
import * as person from "../src/lib/person";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  i18n: { language: "en" },
  t: (key: string, args?: { language?: string }) => args?.language || key,
}) }));
vi.mock("../src/lib/useSetupStatus", () => ({
  cachedStatus: () => null,
  useSetupStatus: () => ({
    status: { components: [], gpu: { cards: [], cudaBuild: true } },
    error: null, refresh: async () => ({}),
  }),
}));
vi.mock("../src/components/setup/ComponentUpdates", () => ({ default: () => null }));
vi.mock("../src/components/setup/HiggsModel", () => ({ default: () => null }));
vi.mock("../src/components/LlmProviders", () => ({ default: () => null }));
vi.mock("../src/components/OpenRouterModelSelect", () => ({ default: () => null }));
vi.mock("../src/components/setup/VoxTrainingComponents", () => ({ default: () => null }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function models(cloud = false) {
  const capabilities: Capabilities = {
    device: "cpu", tts_quant: "", asr_model: "", asr_label: "", ffmpeg: false,
    languages: [], voice_modes: [],
    asr_engines: ["tinyasr"], selection: { asr_engine: "tinyasr", or_asr_on: cloud ? "1" : "0", asr_backend: "gpu" },
  };
  vi.spyOn(api, "capabilities").mockResolvedValue(capabilities);
  const save = vi.spyOn(api, "setSelection").mockResolvedValue({});
  const { container } = await mount(<ModelsSection />);
  const asr = Array.from(container.querySelectorAll<HTMLButtonElement>('button[role="tab"]'))
    .find(tab => tab.textContent === "settings.roleAsr")!;
  await act(async () => asr.click());
  expect(asr.getAttribute("aria-selected")).toBe("true");
  const engine = Array.from(container.querySelectorAll("button[aria-pressed]"))
    .find(button => button.textContent === "tinyAsrLanguages.engine")!;
  const group = engine.parentElement!.parentElement!;
  return { container, engine, save, buttons: Array.from(group.querySelectorAll("button")) };
}

it.each([["CPU", "cpu"], ["Vulkan", "vulkan"], ["GPU (CUDA)", "gpu"]])(
  "saves the shared ASR backend for TinyASR: %s", async (label, backend) => {
    const { engine, buttons, save } = await models();
    expect(engine.getAttribute("aria-pressed")).toBe("true");
    const choices = buttons.filter(button => button.textContent === label);
    expect(choices).toHaveLength(1);
    await act(async () => choices[0].click());
    expect(save.mock.calls).toEqual([["asr_backend", backend]]);
  });

it("keeps OpenRouter active without local ASR device buttons", async () => {
  const { engine, buttons, save } = await models(true);
  expect(engine.getAttribute("aria-pressed")).toBe("false");
  expect(buttons.find(button => button.textContent === "OpenRouter")?.getAttribute("aria-pressed")).toBe("true");
  for (const label of ["CPU", "Vulkan", "GPU (CUDA)"]) {
    expect(buttons.map(button => button.textContent)).not.toContain(label);
  }
  expect(save).not.toHaveBeenCalled();
});

it.each([["zh-Hant", "tinyasr-zh"], ["ar-Levantine", "tinyasr-ar"], ["ja", ""]])(
  "opens exact language %s from a field without sending its contents or retrying", async (language, unit) => {
    vi.spyOn(person, "byPerson").mockReturnValue(true);
    const network = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(async () => new Response(JSON.stringify({
      error: "dictation_tinyasr_pack", args: { language, packages: unit ? [unit] : [] },
    }), { status: 409 }));
    vi.stubGlobal("fetch", network);
    const area = createRef<HTMLTextAreaElement>();
    const onChange = vi.fn();
    const { container } = await mount(<><textarea ref={area} defaultValue="private" />
      <FieldDictation area={area} value="private" onChange={onChange} targetKey="field" /></>);
    await act(async () => container.querySelector<HTMLButtonElement>('button[aria-label="fieldDictation.start"]')!.click());
    const alert = container.querySelector('[role="alert"]')!;
    expect(alert.textContent).toContain(language);
    const opened = vi.fn();
    window.addEventListener(OPEN_SETTINGS_EVENT, opened, { once: true });
    await act(async () => alert.querySelector("button")!.click());
    expect(opened.mock.calls[0][0].detail).toBe("models:tinyasr/" + language);
    expect(onChange).not.toHaveBeenCalled();
    expect(area.current!.value).toBe("private");
    expect(network).toHaveBeenCalledTimes(1);
    const [url, init] = network.mock.calls[0];
    expect(url).toBe(BASE + "/record/dictation");
    expect(JSON.parse(String(init.body))).toEqual({ op: "start", lang: "auto", names: [] });
  });

it("focuses the weights section with the exact variant selected", async () => {
  const { container, save } = await models();
  await act(async () => {
    window.dispatchEvent(new CustomEvent(OPEN_SETTINGS_EVENT, { detail: "models:tinyasr/zh-Hant" }));
  });
  expect(document.activeElement).toBe(container.querySelector('[data-model="tinyasr"]'));
  expect(container.querySelector<HTMLSelectElement>('[aria-label="tinyAsrLanguages.title"]')?.value).toBe("zh-Hant");
  expect(save).not.toHaveBeenCalled();
});
