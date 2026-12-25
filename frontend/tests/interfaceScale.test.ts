import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setUiScale, UI_SCALE_EVENT } from "../src/lib/uiScale";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/i18n", () => ({ LANGS: ["en"], DUB_LANGS: [] }));
vi.mock("../src/lib/theme", () => ({ THEMES: ["dark"], savedTheme: () => "dark" }));
vi.mock("../src/lib/voiceGate", () => ({ voiceGateApi: { get: async () => ({ autostart: false }) } }));
vi.mock("../src/lib/simpleMode", () => ({ useSimpleMode: () => false }));
vi.mock("../src/lib/livePlayback", () => ({ livePlaybackEnabled: () => false }));
vi.mock("../src/lib/sfx", () => ({ sfxEnabled: () => false }));
vi.mock("../src/lib/masterVolume", () => ({ masterVolume: () => 1, MASTER_VOLUME_EVENT: "volume" }));
vi.mock("../src/components/settings/ShortcutsSection", () => ({ default: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const { default: InterfaceSection } = await vi.importActual<{ default: ComponentType }>(
  "../src/components/settings/InterfaceSection",
);
const events = vi.fn();
let container: HTMLElement;
let root: Root;
let slider: HTMLInputElement;

beforeEach(async () => {
  setUiScale(100);
  events.mockClear();
  window.addEventListener(UI_SCALE_EVENT, events);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => { root.render(createElement(InterfaceSection)); });
  const label = Array.from(container.querySelectorAll("label")).find(
    (element) => element.textContent.includes("prefs.uiScale"),
  )!;
  slider = document.getElementById(label.htmlFor) as HTMLInputElement;
});

afterEach(() => {
  act(() => { root.unmount(); });
  container.remove();
  window.removeEventListener(UI_SCALE_EVENT, events);
  localStorage.removeItem("speech-studio:uiScale");
  document.documentElement.style.zoom = "";
});

function pointer(type: string, pointerId = 1, target: EventTarget = slider, pointerType = "mouse") {
  act(() => {
    target.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId, pointerType, button: 0 }));
  });
}

function input(value: number) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, String(value));
    slider.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function expectScale(displayed: number, applied: number, count: number) {
  expect(slider.value).toBe(String(displayed));
  expect(slider.nextElementSibling?.textContent).toBe(displayed + "%");
  expect(document.documentElement.style.zoom).toBe(String(applied / 100));
  expect(localStorage.getItem("speech-studio:uiScale")).toBe(String(applied));
  expect(events).toHaveBeenCalledTimes(count);
}

describe("interface scale slider", () => {
  it.each(["mouse", "pen", "touch"])("previews a %s drag until release outside", (kind) => {
    expect([slider.type, slider.min, slider.max, slider.step]).toEqual(["range", "90", "150", "10"]);
    pointer("pointerdown", 1, slider, kind);
    input(120);
    expectScale(120, 100, 0);
    input(150);
    expectScale(150, 100, 0);
    pointer("pointerup", 1, document.body, kind);
    expectScale(150, 150, 1);
    pointer("lostpointercapture");
    pointer("pointerup");
    expectScale(150, 150, 1);
  });

  it("commits a track click but not a drag back to the starting value", () => {
    pointer("pointerdown");
    input(90);
    expectScale(90, 100, 0);
    pointer("pointerup");
    expectScale(90, 90, 1);
    pointer("pointerdown");
    input(110);
    input(90);
    pointer("pointerup");
    expectScale(90, 90, 1);
  });

  it.each(["pointercancel", "lostpointercapture", "blur"])("discards on %s and allows another drag", (type) => {
    pointer("pointerdown");
    input(130);
    if (type === "blur") {
      act(() => { window.dispatchEvent(new Event("blur")); });
    } else {
      pointer(type);
    }
    expectScale(100, 100, 0);
    pointer("pointerup");
    pointer("pointerdown", 2);
    input(140);
    expectScale(140, 100, 0);
    pointer("pointerup", 2);
    expectScale(140, 140, 1);
  });

  it("ignores other pointers", () => {
    pointer("pointerdown");
    input(120);
    pointer("pointerdown", 2);
    pointer("pointercancel", 2);
    pointer("lostpointercapture", 2);
    pointer("pointerup", 2);
    expectScale(120, 100, 0);
    pointer("pointerup");
    expectScale(120, 120, 1);
  });

  it("keeps an external change even if the old drag continues", () => {
    pointer("pointerdown");
    input(130);
    act(() => { setUiScale(90); });
    expectScale(90, 90, 1);
    input(150);
    pointer("pointerup");
    expectScale(90, 90, 1);
    input(110);
    expectScale(110, 110, 2);
  });

  it("applies native input without a pointer immediately", () => {
    input(90);
    expectScale(90, 90, 1);
    input(150);
    expectScale(150, 150, 2);
  });

  it("does not save a pending drag after unmount", async () => {
    pointer("pointerdown");
    input(140);
    act(() => { root.render(null); });
    pointer("pointerup", 1, window);
    await act(async () => { root.render(createElement(InterfaceSection)); });
    slider = container.querySelector<HTMLInputElement>('input[type="range"]')!;
    expectScale(100, 100, 0);
  });
});
