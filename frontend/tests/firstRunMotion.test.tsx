import type { Window as HappyWindow } from "happy-dom";
import { act } from "react";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import type { DownloadJob, HardwarePresets, SetupComponent, SetupStatus } from "../src/lib/api";
import { mount, unmountAll } from "./support/mounted";

const { device } = (window as unknown as HappyWindow).happyDOM.settings;
const originalPreference = device.prefersReducedMotion;
const matchMedia = window.matchMedia.bind(window);
const preference = matchMedia("(prefers-reduced-motion)");
const originalLang = document.documentElement.lang;

beforeAll(() => {
  // Happy DOM calls onfinish(event) without a receiver. Browsers pass the
  // Animation as `this`; keep the real timer, event, and Motion callback.
  let prototype = window.Animation.prototype;
  while (!Object.hasOwn(prototype, "onfinish")) prototype = Object.getPrototypeOf(prototype);
  const setter = Object.getOwnPropertyDescriptor(prototype, "onfinish")!.set!;
  vi.spyOn(prototype, "onfinish", "set").mockImplementation(function (this: Animation, fn) {
    setter.call(this, fn?.bind(this) ?? null);
  });
  vi.spyOn(window, "matchMedia").mockImplementation(query =>
    query === preference.media ? preference : matchMedia(query));
});

afterAll(() => {
  device.prefersReducedMotion = originalPreference;
  preference.dispatchEvent(new Event("change"));
  document.documentElement.lang = originalLang;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function activate(button: HTMLButtonElement) {
  expect(button.disabled).toBe(false);
  expect(button.tabIndex).toBeGreaterThanOrEqual(0);
  await act(async () => button.focus());
  expect(document.activeElement).toBe(button);
  await act(async () => {
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    // Synthetic key events don't perform the browser's default button activation.
    if (button.dispatchEvent(enter)) button.click();
  });
}

it.each([
  ["no-preference", "windows-x64"],
  ["reduce", "windows-x64"],
  ["no-preference", "macos-arm64"],
  ["reduce", "macos-arm64"],
])("FirstRun remains usable after re-entry with %s on %s", async (mode, platform) => {
  device.prefersReducedMotion = mode;
  preference.dispatchEvent(new Event("change"));
  expect(window.matchMedia(`(prefers-reduced-motion: ${mode})`).matches).toBe(true);
  expect(preference.matches).toBe(mode === "reduce");
  const inventory: HardwarePresets = {
    hardware: {
      platform, gpuName: "", totalVramGb: 0, totalRamGb: 16, hasGpu: false,
      recommended: "cpu", reason: "CPU", ffmpeg_available: true, ready_tts: ["supertonic"],
    },
    current: "custom",
    presets: [
      { id: "custom", title: "Custom", subtitle: "" },
      { id: "cpu", title: "CPU", subtitle: "Supertonic",
        availability: { state: "ready", reason: null, tts: "supertonic", llm: "local" } },
      { id: "cuda", title: "CUDA", subtitle: "NVIDIA",
        availability: { state: "unavailable", reason: "no_nvidia", tts: null, llm: null } },
    ],
  };
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url.includes("/v1/hub/state")) return Response.json({
      items: [], privacyError: null, local_only: false, news: { enabled: false },
      telemetry: { enabled: false, acknowledged: false, disabledByEnv: false, install: null },
    });
    if (url.endsWith("/engine/presets")) return Response.json(inventory);
    if (url.endsWith("/engine/preset") && init?.method === "POST") {
      const { id } = JSON.parse(String(init.body));
      inventory.current = id;
      return Response.json({ ok: true, id, applied: [] });
    }
    return Response.json({});
  });
  const { default: FirstRun } = await import("../src/components/setup/FirstRun");
  const { default: i18n } = await import("../src/lib/i18n");
  const { useStore } = await import("../src/store");
  const { api } = await import("../src/lib/api");
  const initial = useStore.getState();
  initial.setStage("setup");
  const component: SetupComponent = {
    id: "ruaccent", name: "RUAccent".repeat(80), purpose: "stress", requirement: "required", delivery: "download",
    size: 1024, spaceNeeded: 2048, installed: false, bytesOnDisk: 0, missing: ["model"],
  };
  let status: SetupStatus = {
    components: [component], ready: false, updates: [],
    downloadPending: 1024, driverOk: true, llamaBuild: "cpu", llamaNote: null,
    modelsDir: "models", freeBytes: 1024, active: null,
    gpu: { nvidia: false, cuda13Ok: false, minDriver: 580, minCompute: "7.5", cards: [] },
  };
  const poll = vi.spyOn(api, "setupStatus").mockImplementation(async () => status);
  const browse = vi.spyOn(api, "setupBrowse").mockImplementation(async () => {
    status = { ...status, freeBytes: 4096 };
    return { picked: true, status, imported: [], errors: [], files: 0 };
  });
  const download = vi.spyOn(api, "setupDownload").mockImplementation(async ids => {
    const job: DownloadJob = {
      id: "job", ids, status: "downloading", phase: "download", downloaded: 0, total: 1024,
      speedBps: 0, waitingS: 0, parts: [], startedAt: 1, updatedAt: 1,
    };
    status = { ...status, active: job };
    return { download: job };
  });
  const intervals = vi.spyOn(globalThis, "setInterval");
  const clears = vi.spyOn(globalThis, "clearInterval");
  async function open() {
    const view = await mount(<FirstRun />);
    const heading = view.container.querySelector("h1")!;
    expect(heading.textContent).toBe(i18n.t("setup.title"));
    expect(heading.closest('[hidden], [inert], [aria-hidden="true"]')).toBeNull();
    await vi.waitFor(() => expect(getComputedStyle(heading.parentElement!).opacity).toBe("1"), { timeout: 5000 });
    const button = (key: "setup.download" | "setup.continue" | "settings.browseFolder" | "uxcomponents.apply") => {
      const matches = Array.from(view.container.querySelectorAll("button")).filter(node =>
        Array.from(node.childNodes).some(child => child.nodeType === Node.TEXT_NODE && child.textContent?.trim() === i18n.t(key)));
      expect(matches).toHaveLength(1);
      return matches[0];
    };
    return { ...view, heading, button };
  }
  try {
    poll.mockRejectedValueOnce(new DOMException("signal timed out", "TimeoutError"));
    const timeout = await open();
    try {
      const alert = timeout.container.querySelector('div[role="alert"]')!;
      expect(alert.textContent).toContain(i18n.t("setup.inventoryTimeout"));
      expect(alert.textContent).not.toContain("signal timed out");
      const retry = alert.querySelector("button")!;
      expect(retry.textContent).toBe(i18n.t("setup.retryInventory"));
      await activate(retry);
      expect(timeout.container.contains(alert)).toBe(false);
      expect(timeout.container.querySelector('input[type="checkbox"][aria-label="' + component.name + '"]')).not.toBeNull();
      expect(download).not.toHaveBeenCalled();
    } finally {
      await timeout.unmount();
    }
    const first = await open();
    const options = first.container.querySelector("select")!.closest("details")!;
    expect(options.open).toBe(false);
    await act(async () => options.querySelector("summary")!.click());
    expect(options.open).toBe(true);
    const checkbox = first.container.querySelector<HTMLInputElement>('input[type="checkbox"][aria-label="' + component.name + '"]')!;
    expect(checkbox.checked).toBe(true);
    expect(checkbox.parentElement!.textContent).toContain(component.name);
    await act(async () => checkbox.click());
    expect(checkbox.checked).toBe(false);
    await act(async () => checkbox.click());
    const preset = first.container.querySelector<HTMLSelectElement>("select")!;
    expect(preset.disabled).toBe(false);
    expect(preset.value).toBe("custom");
    expect(preset.querySelector<HTMLOptionElement>('option[value="cuda"]')!.disabled).toBe(true);
    poll.mockClear();
    await act(async () => {
      preset.value = "cpu";
      preset.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(inventory.current).toBe("custom");
    expect(poll).not.toHaveBeenCalled();
    await activate(first.button("uxcomponents.apply"));
    expect(inventory.current).toBe("cpu");
    expect(poll).toHaveBeenCalled();
    expect(preset.value).toBe("cpu");
    expect(preference.matches).toBe(mode === "reduce");
    expect(useStore.getState().stage).toBe("setup");
    const action = first.button("setup.download");
    expect(action.disabled).toBe(true);
    action.click();
    expect(download).not.toHaveBeenCalled();
    await activate(first.button("settings.browseFolder"));
    await activate(first.button("setup.download"));
    expect(download).toHaveBeenCalledExactlyOnceWith([component.id]);
    expect(first.button("setup.download").disabled).toBe(true);
    const polling = intervals.mock.calls.findIndex(([, delay]) => delay === 1000);
    expect(polling).toBeGreaterThanOrEqual(0);
    await first.unmount();
    expect(clears).toHaveBeenCalledWith(intervals.mock.results[polling].value);
    expect(first.heading.isConnected).toBe(false);

    status = { ...status, active: null, ready: true, components: [], downloadPending: 0 };
    poll.mockClear();
    const second = await open();
    expect(second.container.querySelector("select")!.value).toBe("cpu");
    expect(preference.matches).toBe(mode === "reduce");
    expect(poll).toHaveBeenCalled();
    expect(useStore.getState().stage).toBe("setup");
    await activate(second.button("setup.continue"));
    expect(useStore.getState().stage).toBe("ready");
    await second.unmount();
    expect(second.heading.isConnected).toBe(false);
    expect(download).toHaveBeenCalledExactlyOnceWith([component.id]);
  } finally {
    await unmountAll();
    useStore.setState(initial);
    for (const spy of [poll, browse, download, intervals, clears]) spy.mockRestore();
  }
}, 20000);

it("keeps a long server URL editable after validation fails and refreshes the saved endpoint", async () => {
  const { ServerSettings } = await import("../src/components/LlmProviders");
  const { api } = await import("../src/lib/api");
  const { default: i18n } = await import("../src/lib/i18n");
  const initial = "http://localhost:8080";
  const next = initial + "/" + "endpoint".repeat(80);
  const models = vi.spyOn(api, "serverModels").mockResolvedValue({ models: ["local"] });
  const key = vi.spyOn(api, "serverKey").mockResolvedValue({ configured: true });
  const save = vi.spyOn(api, "setSelection").mockResolvedValue({ srv_url: next });
  const saved = vi.fn();
  const view = await mount(<ServerSettings url={initial} onSaved={saved} />);
  try {
    const input = view.container.querySelector<HTMLInputElement>("input")!;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    const edit = async (url: string) => {
      await act(async () => {
        input.focus();
        setter.call(input, url);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      expect(document.activeElement).toBe(input);
      await act(async () => {
        input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      });
    };
    await edit(next + "#invalid");
    expect(input.value).toBe(next + "#invalid");
    expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("assistantProvider.saveFailed"));
    expect(save).not.toHaveBeenCalled();
    await edit(next);
    expect(save).toHaveBeenCalledExactlyOnceWith("srv_url", next);
    expect(saved).toHaveBeenCalledExactlyOnceWith(next);
    await view.rerender(<ServerSettings url={next} onSaved={saved} />);
    expect(input.value).toBe(next);
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
    models.mockClear();
    await activate(view.container.querySelector<HTMLButtonElement>('button[aria-label="' + i18n.t("providers.refreshModels") + '"]')!);
    expect(models).toHaveBeenCalledExactlyOnceWith(next);
  } finally {
    await view.unmount();
    for (const spy of [models, key, save]) spy.mockRestore();
  }
});
