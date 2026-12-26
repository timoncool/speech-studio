import type { Window as HappyWindow } from "happy-dom";
import { act } from "react";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import type { DownloadJob, SetupComponent, SetupStatus } from "../src/lib/api";
import { mount } from "./support/mounted";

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
  vi.stubGlobal("fetch", async (url: string) => {
    if (url.includes("/v1/hub/state")) return Response.json({
      items: [], privacyError: null, news: { enabled: false },
      telemetry: { enabled: false, acknowledged: false, disabledByEnv: false, install: null },
    });
    return Response.json(url.endsWith("/engine/presets") ? { presets: [], current: "" } : {});
  });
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

it.each(["no-preference", "reduce"])("FirstRun remains usable after re-entry with %s", async mode => {
  device.prefersReducedMotion = mode;
  preference.dispatchEvent(new Event("change"));
  expect(window.matchMedia(`(prefers-reduced-motion: ${mode})`).matches).toBe(true);
  expect(preference.matches).toBe(mode === "reduce");
  const { default: FirstRun } = await import("../src/components/setup/FirstRun");
  const { default: i18n } = await import("../src/lib/i18n");
  const { useStore } = await import("../src/store");
  const { api } = await import("../src/lib/api");
  const initial = useStore.getState();
  initial.setStage("setup");
  const component: SetupComponent = {
    id: "ruaccent", name: "RUAccent", purpose: "stress", requirement: "required", delivery: "download",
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
    await vi.waitFor(() => expect(getComputedStyle(heading.parentElement!).opacity).toBe("1"));
    const button = (key: "setup.download" | "setup.continue" | "settings.browseFolder") => {
      const matches = Array.from(view.container.querySelectorAll("button")).filter(node =>
        Array.from(node.childNodes).some(child => child.nodeType === Node.TEXT_NODE && child.textContent?.trim() === i18n.t(key)));
      expect(matches).toHaveLength(1);
      return matches[0];
    };
    return { ...view, heading, button };
  }
  try {
    const first = await open();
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
    expect(poll).toHaveBeenCalled();
    expect(useStore.getState().stage).toBe("setup");
    await activate(second.button("setup.continue"));
    expect(useStore.getState().stage).toBe("ready");
    await second.unmount();
    expect(second.heading.isConnected).toBe(false);
    expect(download).toHaveBeenCalledExactlyOnceWith([component.id]);
  } finally {
    useStore.setState(initial);
    for (const spy of [poll, browse, download, intervals, clears]) spy.mockRestore();
  }
});
