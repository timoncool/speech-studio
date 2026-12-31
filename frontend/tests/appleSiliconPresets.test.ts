import "./support/initialLanguage";
import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, SELECTION_CHANGED, type HardwarePresets } from "../src/lib/api";
import { speechApi } from "../src/lib/speech";
import i18n from "../src/lib/i18n";

vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/lib/speech", () => ({
  speechApi: {
    engines: vi.fn(async () => ({ engines: [
      { id: "higgs", name: "Higgs", unavailable: "Install CUDA" },
      { id: "qwen3-tts", name: "Qwen Metal", unavailable: null, needs_voice: false, languages: ["en"] },
      { id: "google", name: "Google", unavailable: null },
    ] })),
    list: vi.fn(async () => ({ projects: [] })),
    create: vi.fn(), synth: vi.fn(), export: vi.fn(),
  },
}));

type Props = { onOpen: (id: string) => void; onClose: () => void; onApplied: () => void };
type Screen = ComponentType<Props>;
const { default: Presets } = await vi.importActual<{ default: Screen }>("../src/components/setup/PresetsSection");
const { default: Home } = await vi.importActual<{ default: Screen }>("../src/components/speech/ProjectsHome");
const { default: Quick } = await vi.importActual<{ default: Screen }>("../src/components/speech/QuickSpeak");
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function mac(): HardwarePresets {
  return {
    current: "custom",
    hardware: {
      gpuName: "", totalVramGb: 0, totalRamGb: 16, hasGpu: false, recommended: "missing", reason: "Install CUDA",
      platform: "macos-arm64", ffmpeg_available: true, ready_tts: ["qwen3-tts"],
    },
    presets: [
      { id: "custom", title: "Custom", subtitle: "" },
      { id: "metal", title: "Metal", subtitle: "Local", availability: { state: "ready", reason: null, tts: "qwen3-tts", llm: "gemma" } },
      { id: "missing", title: "Incomplete", subtitle: "Install CUDA", availability: { state: "unconfirmed", reason: "Install CUDA", tts: "qwen3-tts", llm: null } },
      { id: "old", title: "Old", subtitle: "" },
    ],
  };
}

let inventory: HardwarePresets;
let host: HTMLElement;
let root: Root;
let renderKey = 0;
const onApplied = vi.fn();
const mount = (screen: Screen) => act(async () => {
  root.render(createElement(screen, { key: ++renderKey, onApplied, onOpen: vi.fn(), onClose: vi.fn() }));
});
const select = () => host.querySelector("select")!;
const option = (id: string) => host.querySelector<HTMLOptionElement>(`option[value="${id}"]`)!;
const change = (id: string) => act(async () => {
  select().value = id;
  select().dispatchEvent(new Event("change", { bubbles: true }));
});
const refresh = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  inventory = mac();
  vi.spyOn(api, "hwPresets").mockImplementation(async () => inventory);
  vi.spyOn(api, "applyPreset").mockImplementation(async (id) => {
    inventory = { ...inventory, current: id };
    window.dispatchEvent(new Event(SELECTION_CHANGED));
    return { ok: true, id, applied: [] };
  });
  vi.spyOn(api, "setSelection").mockResolvedValue({});
  vi.spyOn(api, "selectModel").mockResolvedValue({});
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  expect(api.setSelection).not.toHaveBeenCalled();
  expect(api.selectModel).not.toHaveBeenCalled();
  vi.restoreAllMocks();
  localStorage.clear();
});

it("separates missing tools from unconfirmed LLM and never recommends a disabled preset", async () => {
  inventory.hardware.ffmpeg_available = false;
  await mount(Presets);
  expect(host.textContent).toMatch(/ffprobe/);
  expect(host.textContent).toMatch(/LLM/);
  expect(host.innerHTML).not.toMatch(/CUDA|NVIDIA|★/);
  expect(option("metal").disabled).toBe(true);
  expect(option("custom").disabled).toBe(false);
  inventory = mac();
  await refresh();
  expect(host.textContent).not.toMatch(/ffprobe/);
  expect(option("metal").disabled).toBe(false);
  expect(option("missing").disabled).toBe(true);
  expect(option("old").disabled).toBe(true);
  expect(api.applyPreset).not.toHaveBeenCalled();
});

it("shows read and apply errors and restores the confirmed current on reopen", async () => {
  vi.mocked(api.hwPresets).mockRejectedValueOnce(new Error("read failure"));
  await mount(Presets);
  expect(host.textContent).toContain("read failure");
  await act(async () => host.querySelector("button")!.click());
  vi.mocked(api.applyPreset).mockRejectedValueOnce(new Error("write failure"));
  const apply = () => act(async () => [...host.querySelectorAll("button")]
    .find(button => button.textContent === i18n.t("uxcomponents.apply"))!.click());
  await change("metal");
  expect(api.applyPreset).not.toHaveBeenCalled();
  await apply();
  expect(host.textContent).toContain("write failure");
  expect(select().value).toBe("metal");
  await mount(Presets);
  expect(select().value).toBe("custom");
  expect(onApplied).not.toHaveBeenCalled();
  await change("metal");
  await apply();
  expect(onApplied).toHaveBeenCalledTimes(1);
  expect(select().value).toBe("metal");
  await mount(Presets);
  expect(select().value).toBe("metal");
  expect(api.applyPreset).toHaveBeenCalledTimes(2);
  expect(api.applyPreset).toHaveBeenCalledWith("metal");
});

it("ignores an older reply and shows a removed current rather than the first preset", async () => {
  let finish!: (value: HardwarePresets) => void;
  vi.mocked(api.hwPresets).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await mount(Presets);
  inventory.current = "gone";
  await refresh();
  await act(async () => finish(mac()));
  expect(select().value).toBe("gone");
  expect(option("gone").disabled).toBe(true);
  expect(api.applyPreset).not.toHaveBeenCalled();
});

it.each(["windows-x86_64", undefined])("keeps legacy presets but skips unavailable Higgs for %s", async (platform) => {
  inventory.hardware.platform = platform;
  delete inventory.hardware.ready_tts;
  await mount(Presets);
  expect(option("old").disabled).toBe(false);
  await mount(Home);
  expect(select().value).toBe("qwen3-tts");
  expect(option("higgs").disabled).toBe(true);
  expect(api.applyPreset).not.toHaveBeenCalled();
});

for (const [name, screen] of [["project", Home], ["quick", Quick]] as const) {
  it(`${name}: requires an explicit local choice, remembers it and blocks stale or incomplete readiness`, async () => {
    inventory.presets = inventory.presets.filter((p) => p.id !== "metal");
    await mount(screen);
    expect(select().value).toBe("");
    expect(option("higgs").disabled).toBe(true);
    expect(option("google").disabled).toBe(false);
    expect(host.innerHTML).not.toMatch(/CUDA/);
    await change("qwen3-tts");
    await mount(screen);
    expect(select().value).toBe("qwen3-tts");
    inventory = mac();
    inventory.hardware.ffmpeg_available = false;
    await refresh();
    expect(host.textContent).toContain("ffprobe");
    inventory = mac();
    delete inventory.hardware.ready_tts;
    await refresh();
    expect(select().value).toBe("qwen3-tts");
    expect(option("qwen3-tts").disabled).toBe(true);
    expect(host.textContent).toContain("TTS");
    expect(api.applyPreset).not.toHaveBeenCalled();
    expect(speechApi.create).not.toHaveBeenCalled();
    expect(speechApi.synth).not.toHaveBeenCalled();
  });
}

it("creates a project with the explicitly chosen engine only", async () => {
  await mount(Home);
  const create = host.querySelector<HTMLButtonElement>(`[role="tabpanel"] button[aria-label="${i18n.t("uxhome.editor")}"]`)!;
  expect(create.disabled).toBe(true);
  await change("qwen3-tts");
  vi.mocked(speechApi.create).mockRejectedValueOnce(new Error("stop after create"));
  await act(async () => create.click());
  expect(speechApi.create).toHaveBeenCalledWith(expect.objectContaining({ engine: "qwen3-tts" }));
  expect(speechApi.synth).not.toHaveBeenCalled();
});
