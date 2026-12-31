// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import QualitySection from "../src/components/settings/QualitySection";
import VoiceGateSection from "../src/components/settings/VoiceGateSection";
import { mount } from "./support/mounted";
import en from "../src/locales/en.json";
import pack from "../src/locales/additions/uxresources.json";

const { api, gate } = vi.hoisted(() => ({
  api: { capabilities: vi.fn(), setSelection: vi.fn() },
  gate: { get: vi.fn(), set: vi.fn(), test: vi.fn(), score: vi.fn() },
}));
vi.mock("../src/lib/api", () => ({ api }));
vi.mock("../src/lib/mcpBridge", () => ({ SETTINGS_CHANGED: "settings", useChanged: vi.fn() }));
vi.mock("../src/components/settings/DiagnosticsPanel", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null }));
vi.mock("../src/lib/voiceGate", () => ({ voiceGateApi: gate }));
vi.mock("../src/lib/voices", () => ({ errorText: (e: Error) => e.message }));
vi.mock("../src/lib/talk", () => ({ talkApi: { level: async () => ({ level: 0 }) } }));
vi.mock("../src/lib/useSetupStatus", () => ({ useSetupStatus: () => ({ status: null }) }));
vi.mock("../src/components/talk/LevelMeter", () => ({ default: () => null }));
vi.mock("../src/components/DownloadProgress", () => ({ default: () => null }));
vi.mock("react-i18next", () => {
  const t = (key: string, options?: { n: string }) => {
    const [group, name] = key.split(".");
    const strings: Record<string, Record<string, unknown>> = {
      uxresources: pack.en.uxresources, prefs: en.prefs, voiceGate: en.voiceGate,
    };
    const value = strings[group]?.[name];
    return typeof value === "string" ? value.replace("{{n}}", options?.n || "") : key;
  };
  return { useTranslation: () => ({ t, i18n: { language: "en" } }) };
});

const copy = pack.en.uxresources;
const profile = {
  enabled: true, enrolled: true, threshold: 0.71, wake_threshold: 0.42,
  wake_word: "example", wake_words: [], wake_lang: null,
};

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.resetAllMocks();
  gate.get.mockResolvedValue(profile);
  gate.set.mockImplementation(async (patch) => patch);
  gate.test.mockResolvedValue({});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function clickText(container: Element, text: string) {
  const button = Array.from(container.querySelectorAll("button")).find((item) => item.textContent?.trim() === text);
  expect(button).toBeDefined();
  await act(async () => button!.click());
}

it("shows the automatic idle limit without writing a new profile", async () => {
  api.capabilities.mockResolvedValue({ selection: {} });
  const { container } = await mount(<QualitySection />);
  const status = container.querySelector('[role="status"]')!;
  expect(status.textContent).toContain(copy.auto);
  expect(status.textContent).toContain("15 min");
  expect(container.querySelector("details")!.open).toBe(false);
  expect(api.setSelection).not.toHaveBeenCalled();
});

it("restores both manual memory settings and leaves diagnostics untouched", async () => {
  const selection = { tts_idle_unload_min: "0", tts_keep_loaded: "1", bench: "1" };
  api.capabilities.mockResolvedValue({ selection });
  let saved = selection;
  api.setSelection.mockImplementation(async (key, value) => {
    saved = { ...saved, [key]: value };
    return saved;
  });
  const { container } = await mount(<QualitySection />);
  expect(container.querySelector('[role="status"]')!.textContent).toContain(en.prefs.idleNever);
  expect(api.setSelection).not.toHaveBeenCalled();
  await clickText(container, copy.useAuto);
  expect(saved).toEqual({ tts_idle_unload_min: "15", tts_keep_loaded: "0", bench: "1" });
  await clickText(container, copy.restore);
  expect(saved).toEqual(selection);
  expect(container.querySelector("select")!.value).toBe("0");
  expect(container.querySelector('[role="switch"]')!.getAttribute("aria-checked")).toBe("true");
});

it("does not fill in a missing language on open and restores each threshold independently", async () => {
  const { container } = await mount(<VoiceGateSection />);
  expect(gate.set).not.toHaveBeenCalled();
  const panels = container.querySelectorAll("details");
  for (const [index, key, standard] of [[0, "threshold", 0.5], [1, "wake_threshold", 0.6]] as const) {
    const panel = panels[index];
    expect(panel.open).toBe(false);
    panel.open = true;
    await clickText(panel, copy.useAuto);
    expect(gate.set).toHaveBeenLastCalledWith({ [key]: standard });
    expect(panel.querySelector("summary")!.textContent).toContain(standard * 100 + "%");
    await clickText(panel, copy.restore);
    expect(gate.set).toHaveBeenLastCalledWith({ [key]: profile[key] });
    expect(panel.querySelector("input")!.value).toBe(String(profile[key]));
  }
});

it("shows an unavailable gate, retries without saving and explains disabling verification", async () => {
  gate.get.mockRejectedValueOnce(new Error("component unavailable"));
  const { container } = await mount(<VoiceGateSection />);
  expect(container.querySelector('[role="alert"]')!.textContent).toContain("component unavailable");
  await clickText(container, copy.retry);
  expect(gate.set).not.toHaveBeenCalled();
  await act(async () => container.querySelector<HTMLButtonElement>('[role="switch"]')!.click());
  expect(gate.set).toHaveBeenCalledWith({ enabled: false });
  expect(container.querySelector('[role="status"]')!.textContent).toContain(copy.unchecked);
  expect(container.querySelector('input[type="text"]')).not.toBeNull();
});

it("keeps the saved threshold when switching to automatic fails", async () => {
  gate.set.mockRejectedValueOnce(new Error("write failed"));
  const { container } = await mount(<VoiceGateSection />);
  const panel = container.querySelector("details")!;
  panel.open = true;
  await clickText(panel, copy.useAuto);
  expect(container.querySelector('[role="alert"]')!.textContent).toContain("write failed");
  expect(panel.querySelector("summary")!.textContent).toContain("71%");
  await clickText(panel, copy.useAuto);
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(panel.querySelector("summary")!.textContent).toContain("50%");
});

it("reports a failed live score instead of silently displaying a match", async () => {
  vi.useFakeTimers();
  gate.score.mockRejectedValue(new Error("missing speaker model"));
  const { container, unmount } = await mount(<VoiceGateSection />);
  await clickText(container, en.voiceGate.testStart);
  await act(async () => { await vi.advanceTimersByTimeAsync(150); });
  expect(container.querySelector('[role="alert"]')!.textContent).toContain("missing speaker model");
  await unmount();
  expect(gate.test).toHaveBeenLastCalledWith(false);
});
