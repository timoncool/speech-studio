import { act } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import TopBar from "../src/components/shell/TopBar";
import ResourceMonitor from "../src/components/ResourceMonitor";
import i18n from "../src/lib/i18n";
import { binding } from "../src/lib/shortcuts";
import { setUiScale } from "../src/lib/uiScale";
import { useStore } from "../src/store";
import { mount } from "./support/mounted";

const server = vi.hoisted(() => {
  const state = { recording: false, clears: 0 };
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    switch (new URL(url, "http://localhost").pathname) {
      case "/settings/ui-lang": return Response.json({});
      case "/v1/hub/state": return Response.json({ items: [] });
      case "/journal":
        if (init?.method === "DELETE") { state.clears++; return Response.json({}); }
        return Response.json([{ tone: "work", at: Date.now(), text: "Activity".repeat(200) }]);
      case "/mic/state": return Response.json({ on: state.recording, what: "live", asr: "Model".repeat(60), seconds: 32 });
      case "/hw/snapshot": return Response.json({ gpuName: "GPU", totalRam: 1024, gpuUtilization: 47 });
      case "/chat/models": return Response.json({ models: [], assistant: "openrouter", has_key: false });
      case "/engines": return Response.json({ engines: [] });
      case "/engine/presets":
      case "/engine/capabilities":
      case "/setup/catalogue":
      case "/setup/status": return new Response("offline", { status: 503 });
      default: throw new Error("Unexpected request: " + url);
    }
  });
  return state;
});

const observers = new Set<() => void>();
let width: number;
let fullWidth: number;
const iconsWidth = 540;
const dockWidth = 210;

// happy-dom has neither intrinsic layout nor the browser's keyboard default actions.
function resize(next: number) {
  width = next;
  act(() => { for (const notify of [...observers]) notify(); });
}

function controls() {
  return Array.from(document.querySelectorAll<HTMLElement>("button, select")).filter(
    (element) => !element.closest('[inert], [hidden], [aria-hidden="true"], [disabled]'),
  );
}

function find(name: string) {
  return controls().find((button) => button.getAttribute("aria-label") === name);
}

function settingsLabel() {
  return `${i18n.t("prefs.title")} (${binding("settings")})`;
}

function control(name: string) {
  const button = find(name);
  expect(button, name).toBeDefined();
  return button!;
}

async function settle() {
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
}

async function click(button: HTMLElement, pointerType = "mouse") {
  await act(async () => {
    const event = { bubbles: true, pointerType, isPrimary: true };
    button.dispatchEvent(new PointerEvent("pointerdown", event));
    button.focus();
    button.dispatchEvent(new PointerEvent("pointerup", event));
    button.dispatchEvent(new PointerEvent("click", event));
  });
  await settle();
}

async function key(key: string) {
  const target = document.activeElement as HTMLElement;
  await act(async () => {
    let clicked = false;
    const track = () => { clicked = true; };
    target.addEventListener("click", track);
    const allowed = target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    target.dispatchEvent(new KeyboardEvent("keyup", { key, bubbles: true }));
    target.removeEventListener("click", track);
    if (allowed && key === "Tab" && target === document.activeElement) {
      const order = controls();
      order[order.indexOf(target) + 1].focus();
    }
    if (allowed && !clicked && (key === "Enter" || key === " ") && target instanceof HTMLButtonElement) target.click();
  });
  await settle();
}

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  vi.stubGlobal("innerWidth", 1440);
  vi.stubGlobal("ResizeObserver", class {
    private notify: () => void;
    constructor(notify: () => void) { this.notify = notify; }
    observe() { observers.add(this.notify); }
    disconnect() { observers.delete(this.notify); }
  });
  width = 1440;
  fullWidth = 1220;
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches("header") ? width : 0;
  });
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
    if (!this.hasAttribute("data-fit")) return 0;
    const intrinsic = this.dataset.fit === "full" ? fullWidth : iconsWidth;
    return intrinsic + (this.querySelector("#dock-slot button") ? dockWidth : 0);
  });
  server.recording = false;
  server.clears = 0;
  useStore.setState({ ...useStore.getInitialState(), stage: "ready" });
  await i18n.changeLanguage("en");
  setUiScale(100);
});

afterEach(() => {
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
  localStorage.clear();
  document.documentElement.style.zoom = "";
});

afterAll(() => {
  vi.unstubAllGlobals();
  expect(observers.size).toBe(0);
});

describe("TopBar", () => {
  it("counts down a sampled ETA and hides it if recognition stalls", async () => {
    const clock = vi.spyOn(Date, "now").mockReturnValue(100000);
    const report = useStore.getState().setProgress;
    const job = { id: "asr", phase: "running" as const, start: 82000 };
    report("asr", "Recognizing", 45, job);
    const { container } = await mount(<TopBar />);
    expect(container.textContent).toContain("0:22");
    clock.mockReturnValue(106000);
    act(() => {
      report("asr", "Recognizing speech", 45, job);
      vi.advanceTimersByTime(6000);
    });
    expect(container.textContent).toContain("0:16");
    clock.mockReturnValue(124000);
    act(() => { vi.advanceTimersByTime(18000); });
    expect(container.textContent).toContain("45%");
    expect(container.textContent).not.toMatch(/0:\d\d/);
  });

  it("1440: scale and gear", async () => {
    const { container } = await mount(<><TopBar /><ResourceMonitor /></>);
    await settle();
    expect(control(i18n.t("monitor.popOut"))).toBeTruthy();
    const strip = container.querySelector<HTMLElement>("[data-fit]")!;
    const gear = control(settingsLabel());
    gear.focus();
    for (const scale of [90, 150, 100]) {
      width = 1440 / (scale / 100);
      act(() => { setUiScale(scale); });
      expect(window.innerWidth).toBe(1440);
      expect(document.activeElement).toBe(gear);
      expect(control(settingsLabel())).toBe(gear);
      if (scale === 150) {
        expect(width).toBe(960);
        expect(fullWidth).toBeGreaterThan(width);
        expect(iconsWidth + dockWidth).toBeGreaterThan(width / 1.5);
        expect(strip.dataset.fit).toBe("icons");
        await click(gear);
        expect(container.querySelector('[role="dialog"] h3')!.textContent).toBe(i18n.t("prefs.sections.models"));
        await key("Escape");
        await click(control(i18n.t("chat.title")));
        expect(container.querySelector("aside")).not.toBeNull();
        expect(control(settingsLabel())).toBe(gear);
        await click(gear);
        const dialog = container.querySelector('[role="dialog"]')!;
        expect(dialog.querySelector("h3")!.textContent).toBe(i18n.t("prefs.sections.models"));
        expect(dialog.contains(document.activeElement)).toBe(true);
        await key("Escape");
        expect(container.contains(dialog)).toBe(false);
      } else {
        expect(strip.dataset.fit).toBe("full");
      }
    }
  });

  it("long translation", async () => {
    const { container } = await mount(<><TopBar /><main data-mcp-page="Speech: Example" /></>);
    const strip = container.querySelector<HTMLElement>("[data-fit]")!;
    const language = control(i18n.t("prefs.uiLanguage")) as HTMLSelectElement;
    const original = i18n.getResource("fr", "t", "nav.new");
    const long = original.repeat(32);
    i18n.addResource("fr", "t", "nav.new", long);
    try {
      language.focus();
      fullWidth = 2400;
      await act(async () => {
        language.value = "fr";
        language.dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(strip.dataset.fit).toBe("icons");
      expect(document.activeElement).toBe(language);
      vi.stubGlobal("innerWidth", 375);
      resize(375);
      width = 250;
      act(() => { setUiScale(150); });
      expect(control(i18n.t("nav.more")).getAttribute("aria-expanded")).toBe("true");
      expect(document.activeElement).toBe(language);
      expect(controls().some((button) => button.textContent === long)).toBe(true);
      await key("Escape");
      expect(find(settingsLabel())).toBeUndefined();
      await click(control(i18n.t("nav.more")));
      await click(control(settingsLabel()));
      expect(container.querySelector('[role="dialog"] h3')!.textContent).toBe(i18n.t("prefs.sections.models"));
    } finally {
      i18n.addResource("fr", "t", "nav.new", original);
    }
  });

  it("container and late dock", async () => {
    const { container, rerender, unmount } = await mount(<><TopBar /></>);
    const slot = container.querySelector("#dock-slot")!;
    const gear = control(settingsLabel());
    resize(680);
    expect(control(settingsLabel())).toBe(gear);
    await rerender(<><TopBar /><ResourceMonitor /></>);
    await settle();
    expect(window.innerWidth).toBe(1440);
    expect(container.querySelectorAll("#dock-slot")).toHaveLength(1);
    expect(slot.querySelector("button")).not.toBeNull();
    expect(find(settingsLabel())).toBeUndefined();
    expect(find(i18n.t("monitor.popOut"))).toBeUndefined();
    const more = control(i18n.t("nav.more"));
    await click(more);
    expect(document.activeElement).toBe(control(i18n.t("monitor.popOut")));
    await key("Escape");
    expect(document.activeElement).toBe(more);
    resize(1440);
    expect(document.activeElement).toBe(control(i18n.t("monitor.popOut")));
    expect(find(i18n.t("nav.more"))).toBeUndefined();
    expect(control(settingsLabel())).toBe(gear);
    resize(680);
    expect(control(i18n.t("nav.more")).getAttribute("aria-expanded")).toBe("true");
    await click(control(i18n.t("monitor.popOut")));
    await settle();
    expect(localStorage.getItem("fl:monitor:on")).toBe("1");
    expect(container.querySelector("#dock-slot")).toBe(slot);
    expect(control(settingsLabel())).toBe(gear);
    await unmount();
    expect(observers.size).toBe(0);
  });

  it("375: touch, keys and assistant", async () => {
    vi.stubGlobal("innerWidth", 375);
    width = 375 / 1.5;
    expect(iconsWidth).toBeGreaterThan(width);
    setUiScale(150);
    server.recording = true;
    const { container } = await mount(<TopBar />);
    expect(control(i18n.t("mic.off"))).toBeTruthy();
    await click(control(i18n.t("modes.listening")), "touch");
    expect(useStore.getState().mode).toBe("listening");
    expect(control(i18n.t("modes.listening")).getAttribute("aria-selected")).toBe("true");
    const more = control(i18n.t("nav.more"));
    expect(find(settingsLabel())).toBeUndefined();
    await click(more, "touch");
    expect(more.getAttribute("aria-expanded")).toBe("true");
    expect(document.activeElement).toBe(control(i18n.t("voices.title")));
    await key("Tab");
    expect(document.activeElement).toBe(control(i18n.t("chat.title")));
    await key(" ");
    const assistant = container.querySelector("aside")!;
    expect(assistant.contains(document.activeElement)).toBe(true);
    more.focus();
    await key("Enter");
    expect(control(i18n.t("chat.title")).getAttribute("aria-pressed")).toBe("true");
    await key("Escape");
    expect(document.activeElement).toBe(more);
    expect(more.getAttribute("aria-expanded")).toBe("false");
    expect(container.contains(assistant)).toBe(true);
    await key(" ");
    for (let step = 0; step < 4; step++) await key("Tab");
    expect(document.activeElement).toBe(control(settingsLabel()));
    await key("Enter");
    expect(container.querySelector('[role="dialog"] h3')!.textContent).toBe(i18n.t("prefs.sections.models"));
    await key("Escape");
    expect(container.contains(assistant)).toBe(true);
    expect(document.activeElement).toBe(more);
    await click(more);
    await click(control(settingsLabel()), "touch");
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    await key("Escape");
    await key("Escape");
    expect(container.contains(assistant)).toBe(false);
  });

  it("setup and language", async () => {
    width = 250;
    useStore.setState({ stage: "setup" });
    const { container } = await mount(<TopBar />);
    await click(control(i18n.t("nav.more")));
    expect(container.querySelector('[role="tablist"]')).toBeNull();
    expect(find(i18n.t("voices.title"))).toBeUndefined();
    expect(find(i18n.t("chat.title"))).toBeUndefined();
    expect(controls().filter((button) => button.closest('[role="group"]'))).toHaveLength(4);
    const language = control(i18n.t("prefs.uiLanguage")) as HTMLSelectElement;
    language.focus();
    await act(async () => {
      language.value = "fr";
      language.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(i18n.language).toBe("fr");
    expect(document.activeElement).toBe(language);
    await click(control(`${i18n.t("help.title")} (${binding("help")})`));
    expect(container.querySelector("#help-title")!.textContent).toBe(i18n.t("help.title"));
    await key("Escape");
    await click(control(i18n.t("nav.more")));
    await click(control(settingsLabel()));
    expect(container.querySelector('[role="dialog"] h3')!.textContent).toBe(i18n.t("prefs.sections.models"));
    await key("Escape");
    act(() => { useStore.getState().setStage("offline"); });
    await click(control(i18n.t("nav.more")));
    expect(container.querySelector('[role="tablist"]')).toBeNull();
    expect(controls().filter((button) => button.closest('[role="group"]'))).toEqual([
      control(`${i18n.t("hotkeys.palette")} (${binding("palette")})`),
      control(`${i18n.t("help.title")} (${binding("help")})`), control(settingsLabel()), language,
    ]);
  });

  it("journal over assistant", async () => {
    const { container } = await mount(<TopBar />);
    await click(control(i18n.t("chat.title")));
    resize(250);
    const status = controls().find((button) => button.title === i18n.t("status.log"))!;
    status.focus();
    await key("Enter");
    const log = container.querySelector('[role="log"]')!;
    expect(log.textContent).toContain("Activity".repeat(200));
    expect(document.activeElement).toBe(log);
    await key("Escape");
    expect(document.activeElement).toBe(status);
    expect(container.querySelector("aside")).not.toBeNull();
    await click(status, "touch");
    await click(controls().find((button) => button.textContent === i18n.t("status.clear"))!);
    expect(server.clears).toBe(1);
    expect(container.querySelector('[role="log"]')!.textContent).not.toContain("Activity".repeat(200));
    expect(useStore.getState().activities).toHaveLength(0);
    await key("Escape");
    expect(document.activeElement).toBe(status);
  });

  it("news and repeated resize", async () => {
    const { container } = await mount(<><TopBar /><main data-mcp-page="Speech: Example" /></>);
    const news = control(i18n.t("news.title"));
    await click(news);
    const dialog = container.querySelector('[role="dialog"]')!;
    expect(localStorage.getItem("speech-seen-news")).toBeTruthy();
    for (const next of [375, 820, 250, 1440, 400]) resize(next);
    expect(container.querySelector('[role="dialog"]')).toBe(dialog);
    await key("Escape");
    expect(control(i18n.t("news.title"))).toBe(news);
    await click(control(i18n.t("nav.more")));
    await click(controls().find((button) => button.textContent === i18n.t("nav.new"))!);
    expect(useStore.getState().fresh).toBe(1);
    expect(find(i18n.t("chat.title"))).toBeUndefined();
  });
});
