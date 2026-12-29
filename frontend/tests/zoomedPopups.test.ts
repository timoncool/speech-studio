import { act, createElement, type ComponentType, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LAYER_OPENED, useEscapeLayer } from "../src/lib/escape";
import { applyUiScale, UI_SCALE_EVENT } from "../src/lib/uiScale";

const { default: Hint, Tip } = await vi.importActual<{
  default: ComponentType<{ text: string }>;
  Tip: ComponentType<{ text: string; children: ReactNode }>;
}>("../src/components/Hint");
const { default: Combobox } = await vi.importActual<{
  default: ComponentType<{
    value: string;
    label: string;
    options: { value: string; label: string; disabled?: boolean }[];
    onChange: (value: string) => void;
  }>;
}>("../src/components/Combobox");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLDivElement;
let root: Root;
const options = Array.from({ length: 100 }, (_, i) => ({
  value: String(i), label: `Voice ${i}`, disabled: i === 1,
}));

function viewport(width: number, height: number) {
  vi.stubGlobal("innerWidth", width);
  vi.stubGlobal("innerHeight", height);
}

beforeEach(() => {
  viewport(1440, 900);
  applyUiScale(100);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  document.documentElement.style.zoom = "";
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function portal(role: string) {
  const popup = document.body.querySelector<HTMLElement>(`[role="${role}"]`)!;
  expect(popup.parentElement).toBe(document.body);
  return popup;
}

function openHint(rect: DOMRect) {
  act(() => root.render(createElement(Hint, { text: "Explanation" })));
  const anchor = container.querySelector<HTMLElement>('[role="button"]')!;
  const measure = vi.spyOn(anchor, "getBoundingClientRect").mockReturnValue(rect);
  act(() => anchor.focus());
  const tip = portal("tooltip");
  expect(anchor.getAttribute("aria-describedby")).toBe(tip.id);
  return { anchor, measure, tip };
}

function openList(rect: DOMRect) {
  const onChange = vi.fn();
  act(() => root.render(createElement(Combobox, { options, onChange, label: "Voice", value: "0" })));
  const input = container.querySelector("input")!;
  const measure = vi.spyOn(input.parentElement!, "getBoundingClientRect").mockReturnValue(rect);
  act(() => input.focus());
  const list = portal("listbox");
  expect(input.getAttribute("aria-controls")).toBe(list.id);
  return { input, measure, list, onChange };
}

function fire(target: EventTarget, event: Event) {
  act(() => { target.dispatchEvent(event); });
}

function key(target: HTMLElement, key: string) {
  fire(target, new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
}

function changeScale(percent: number) {
  applyUiScale(percent);
  fire(window, new CustomEvent(UI_SCALE_EVENT, { detail: percent }));
}

function screenBox(popup: HTMLElement, zoom: number) {
  const { left, width, top, bottom, maxHeight } = popup.style;
  const x = parseFloat(left) * zoom;
  const w = parseFloat(width) * zoom;
  return {
    left: x, width: w, right: x + w,
    top: top ? parseFloat(top) * zoom : undefined,
    bottom: bottom ? window.innerHeight - parseFloat(bottom) * zoom : undefined,
    maxHeight: parseFloat(maxHeight) * zoom,
  };
}

describe.each([90, 100, 120, 150])("at %i percent", (percent) => {
  const zoom = percent / 100;

  it("centres the hint, then follows its anchor to either edge on nested scroll", () => {
    applyUiScale(percent);
    const { tip, measure } = openHint(new DOMRect(500, 300, 18, 18));
    let box = screenBox(tip, zoom);
    expect(box.width).toBeCloseTo(280 * zoom);
    expect(box.left + box.width / 2).toBeCloseTo(509);
    expect(box.bottom).toBeCloseTo(300 - 6 * zoom);
    expect(box.top).toBeUndefined();

    measure.mockReturnValue(new DOMRect(1, 20, 18, 18));
    fire(container, new Event("scroll"));
    box = screenBox(tip, zoom);
    expect(box.left).toBeCloseTo(8 * zoom);
    expect(box.top).toBeCloseTo(38 + 6 * zoom);
    expect(box.bottom).toBeUndefined();

    measure.mockReturnValue(new DOMRect(1340, 100, 18, 18));
    fire(container, new Event("scroll"));
    box = screenBox(tip, zoom);
    expect(box.right).toBeCloseTo(1440 - 8 * zoom);
    expect(box.top).toBeCloseTo(118 + 6 * zoom);
  });

  it("fits a scrollable list to the field, flipping above a narrow field near the bottom", () => {
    applyUiScale(percent);
    const { list, measure } = openList(new DOMRect(1080, 500, 300, 45));
    expect(list.querySelectorAll('[role="option"]')).toHaveLength(100);
    expect(list.classList.contains("overflow-auto")).toBe(true);
    let box = screenBox(list, zoom);
    expect(box.left).toBeCloseTo(1080);
    expect(box.right).toBeCloseTo(1380);
    expect(box.top).toBeCloseTo(545 + 4 * zoom);
    expect(box.maxHeight).toBeCloseTo(Math.min(288 * zoom, 900 - 545 - 12 * zoom));

    measure.mockReturnValue(new DOMRect(1350, 820, 85, 30));
    fire(container, new Event("scroll"));
    box = screenBox(list, zoom);
    expect(box.width).toBeCloseTo(200 * zoom);
    expect(box.right).toBeCloseTo(1440 - 8 * zoom);
    expect(box.bottom).toBeCloseTo(820 - 4 * zoom);
    expect(box.top).toBeUndefined();
    expect(box.maxHeight).toBeCloseTo(288 * zoom);

    measure.mockReturnValue(new DOMRect(0, 10, 360, 40));
    fire(window, new Event("resize"));
    box = screenBox(list, zoom);
    expect(box.left).toBeCloseTo(8 * zoom);
    expect(box.width).toBeCloseTo(360);
    expect(box.bottom).toBeUndefined();
  });
});

it("measures Tip after wrapping at the new width, without reopening it", () => {
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    return parseFloat(this.style.width) < 280 ? 200 : 80;
  });
  act(() => root.render(createElement(Tip, { text: "Long explanation", children: createElement("button") })));
  const anchor = container.querySelector("span")!;
  vi.spyOn(anchor, "getBoundingClientRect").mockReturnValue(new DOMRect(300, 270, 18, 18));
  fire(anchor, new MouseEvent("mouseover", { bubbles: true }));
  const tip = portal("tooltip");
  expect(screenBox(tip, 1).bottom).toBeCloseTo(264);
  viewport(375, 750);
  fire(window, new Event("resize"));
  expect(screenBox(tip, 1).right).toBeCloseTo(367);
  changeScale(150);
  const box = screenBox(tip, 1.5);
  expect(box.left).toBeCloseTo(12);
  expect(box.right).toBeCloseTo(363);
  expect(box.top).toBeCloseTo(297);
  expect(box.maxHeight).toBeGreaterThanOrEqual(300);
  expect(box.bottom).toBeUndefined();
  fire(anchor, new MouseEvent("mouseout", { bubbles: true }));
  expect(tip.isConnected).toBe(false);
});

it("lets the user reach overflowing text on the roomier side and releases the hint on close", () => {
  viewport(375, 360);
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const { anchor, measure, tip } = openHint(new DOMRect(100, 220, 18, 18));
  expect(screenBox(tip, 1).bottom).toBe(214);
  expect(screenBox(tip, 1).maxHeight).toBe(206);
  expect(tip.classList.contains("overflow-auto")).toBe(true);
  fire(anchor, new MouseEvent("mouseout", { bubbles: true, relatedTarget: tip }));
  expect(tip.isConnected).toBe(true);
  act(() => anchor.click());
  expect(tip.isConnected).toBe(false);
  expect(anchor.hasAttribute("aria-describedby")).toBe(false);
  measure.mockClear();
  fire(container, new Event("scroll"));
  changeScale(120);
  expect(measure).not.toHaveBeenCalled();
});

it("repositions the open list at 375px and even when the minimum width or height cannot fit", () => {
  viewport(375, 480);
  const { list, measure, input } = openList(new DOMRect(15, 210, 358, 45));
  expect(screenBox(list, 1).width).toBeCloseTo(358);
  changeScale(150);
  const box = screenBox(list, 1.5);
  expect(box.left).toBeCloseTo(12);
  expect(box.right).toBeCloseTo(363);
  expect(box.top).toBeCloseTo(261);
  expect(box.maxHeight).toBeCloseTo(207);
  viewport(180, 60);
  measure.mockReturnValue(new DOMRect(0, 10, 100, 40));
  fire(window, new Event("resize"));
  expect(screenBox(list, 1.5).width).toBeCloseTo(156);
  expect(screenBox(list, 1.5).maxHeight).toBe(0);
  fire(document.body, new MouseEvent("mousedown", { bubbles: true }));
  expect(input.getAttribute("aria-expanded")).toBe("false");
  expect(list.isConnected).toBe(false);
  measure.mockClear();
  changeScale(90);
  fire(window, new Event("resize"));
  fire(container, new Event("scroll"));
  expect(measure).not.toHaveBeenCalled();
});

it("keeps filtering and keyboard selection, skipping disabled options", () => {
  const { input, list, onChange } = openList(new DOMRect(50, 100, 210, 30));
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  setValue.call(input, "voice 1");
  fire(input, new Event("input", { bubbles: true }));
  const shown = list.querySelectorAll('[role="option"]');
  expect(shown).toHaveLength(11);
  expect(shown[0].getAttribute("aria-disabled")).toBe("true");
  key(input, "ArrowDown");
  expect(input.getAttribute("aria-activedescendant")).toBe(shown[1].id);
  key(input, "ArrowUp");
  expect(input.getAttribute("aria-activedescendant")).toBe(shown[10].id);
  key(input, "Enter");
  expect(onChange).toHaveBeenCalledWith("19");
  expect(list.isConnected).toBe(false);
});

it.each(["tooltip", "listbox"])("Escape closes only the %s over a dialog, without interrupting playback", (role) => {
  const closeDialog = vi.fn();
  function Dialog() {
    useEscapeLayer(closeDialog);
    return role === "tooltip"
      ? createElement(Hint, { text: "Explanation" })
      : createElement(Combobox, { options, onChange: vi.fn(), label: "Voice", value: "0" });
  }
  const opened = vi.fn();
  window.addEventListener(LAYER_OPENED, opened);
  try {
    act(() => root.render(createElement(Dialog)));
    expect(opened).toHaveBeenCalledTimes(1);
    const anchor = container.querySelector<HTMLElement>('[role="button"], input')!;
    act(() => anchor.focus());
    const popup = portal(role);
    expect(opened).toHaveBeenCalledTimes(1);
    key(anchor, "Escape");
    expect(popup.isConnected).toBe(false);
    expect(closeDialog).not.toHaveBeenCalled();
    key(document.body, "Escape");
    expect(closeDialog).toHaveBeenCalledTimes(1);
  } finally {
    window.removeEventListener(LAYER_OPENED, opened);
  }
});
