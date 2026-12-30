import { act } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ResourceMonitor from "../src/components/ResourceMonitor";
import TopBar from "../src/components/shell/TopBar";
import type { HwSnapshot } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { pageZoom, setUiScale, UI_SCALE_EVENT } from "../src/lib/uiScale";
import { useStore } from "../src/store";
import { mount } from "./support/mounted";

const snapshot = vi.hoisted(() => {
  const read = vi.fn<() => Promise<HwSnapshot>>();
  vi.stubGlobal("fetch", async (url: string) => {
    switch (new URL(url, "http://localhost").pathname) {
      case "/settings/ui-lang": return Response.json({});
      case "/v1/hub/state": return Response.json({ items: [] });
      case "/journal": return Response.json([]);
      case "/mic/state": return Response.json({ on: false });
      case "/hw/snapshot": return Response.json(await read());
      default: throw new Error("Unexpected request: " + url);
    }
  });
  return read;
});

const gpu: HwSnapshot = {
  gpuName: "NVIDIA GeForce " + "Model".repeat(40), gpuUtilization: 75, temperature: 61,
  totalVram: 16 * 2 ** 30, usedVram: 12 * 2 ** 30, freeVram: 4 * 2 ** 30,
  powerDraw: 210, powerLimit: 280, totalRam: 32 * 2 ** 30, usedRam: 11 * 2 ** 30,
  processRam: 2 ** 30, message: "",
};
const sizes = new Map<Element, () => void>();
let naturalHeight: number;

function viewport(width: number, height: number) {
  vi.stubGlobal("innerWidth", width);
  vi.stubGlobal("innerHeight", height);
  act(() => { window.dispatchEvent(new Event("resize")); });
}

function restore(position: string) {
  localStorage.setItem("fl:monitor:on", "1");
  localStorage.setItem("fl:monitor:pos", position);
}

function button(key: "monitor.popOut" | "float.dock" | "nav.more") {
  const matches = Array.from(document.querySelectorAll("button")).filter((node) =>
    node.getAttribute("aria-label") === i18n.t(key) && !node.closest('[inert], [hidden], [aria-hidden="true"]'));
  expect(matches, key).toHaveLength(1);
  expect(matches[0].disabled).toBe(false);
  return matches[0];
}

function inWindow() {
  const dock = button("float.dock");
  const panel = dock.closest<HTMLElement>(".glass-panel")!;
  expect(panel.contains(dock)).toBe(true);
  expect(dock.classList.contains("shrink-0")).toBe(true);
  const rect = panel.getBoundingClientRect();
  expect(rect.width).toBeGreaterThan(0);
  expect(rect.height).toBeGreaterThan(0);
  expect(rect.left).toBeGreaterThanOrEqual(0);
  expect(rect.top).toBeGreaterThanOrEqual(0);
  expect(rect.right).toBeLessThanOrEqual(window.innerWidth);
  expect(rect.bottom).toBeLessThanOrEqual(window.innerHeight);
  return panel;
}

async function settle() {
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
}

async function activate(target: HTMLButtonElement, input: "Enter" | " " | "mouse" | "touch") {
  if (input === "Enter" || input === " ") {
    expect(document.activeElement).toBe(target);
    await act(async () => {
      const allowed = target.dispatchEvent(new KeyboardEvent("keydown", { key: input, bubbles: true, cancelable: true }));
      target.dispatchEvent(new KeyboardEvent("keyup", { key: input, bubbles: true }));
      if (allowed) target.click();
    });
  } else {
    const event = { bubbles: true, cancelable: true, pointerType: input, pointerId: 7, isPrimary: true, button: 0 };
    act(() => {
      expect(target.dispatchEvent(new PointerEvent("pointerdown", event))).toBe(true);
      target.focus();
    });
    const panel = target.closest<HTMLElement>(".glass-panel");
    const before = panel?.style.cssText;
    act(() => { window.dispatchEvent(new PointerEvent("pointermove", { ...event, clientY: 400 })); });
    expect(panel?.style.cssText).toBe(before);
    await act(async () => {
      target.dispatchEvent(new PointerEvent("pointerup", event));
      target.dispatchEvent(new PointerEvent("click", event));
    });
  }
  await settle();
}

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  vi.stubGlobal("ResizeObserver", class {
    private notify: () => void;
    constructor(notify: () => void) { this.notify = notify; }
    observe(element: Element) { sizes.set(element, this.notify); }
    disconnect() {
      for (const [element, notify] of sizes) if (notify === this.notify) sizes.delete(element);
    }
  });
  viewport(375, 812);
  setUiScale(150);
  naturalHeight = 238;
  // happy-dom has no layout. Supply intrinsic dimensions and the browser's zoomed border box.
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (!this.matches(".glass-panel")) return new DOMRect();
    const z = pageZoom();
    const { left, top, width, maxWidth, maxHeight } = this.style;
    return new DOMRect(parseFloat(left) * z, parseFloat(top) * z,
      Math.min(parseFloat(width), maxWidth ? parseFloat(maxWidth) : Infinity) * z,
      Math.min(naturalHeight, maxHeight ? parseFloat(maxHeight) : Infinity) * z);
  });
  snapshot.mockReset().mockResolvedValue(gpu);
  await i18n.changeLanguage("en");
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
  expect(sizes.size).toBe(0);
});

describe("ResourceMonitor", () => {
  it("compact input", async () => {
    setUiScale(100);
    useStore.setState({ ...useStore.getInitialState(), stage: "ready" });
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.matches("header") ? window.innerWidth / pageZoom() : 0;
    });
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.hasAttribute("data-fit") ? 680 : 0;
    });
    const { container, unmount } = await mount(<><TopBar /><ResourceMonitor /></>);
    await settle();
    const more = button("nav.more");
    more.focus();
    for (const input of ["Enter", " ", "mouse", "touch"] as const) {
      await activate(more, input);
      const chip = button("monitor.popOut");
      expect(document.activeElement).toBe(chip);
      await activate(chip, input);
      expect(more.getAttribute("aria-expanded")).toBe("false");
      expect(container.querySelector("#dock-slot button")).toBeNull();
      expect(localStorage.getItem("fl:monitor:on")).toBe("1");
      inWindow();
      if (input === "Enter") act(() => { setUiScale(150); });
      inWindow();
      const dock = button("float.dock");
      expect(document.activeElement).toBe(dock);
      await activate(dock, input);
      expect(container.querySelector(".glass-panel")).toBeNull();
      expect(container.querySelectorAll("#dock-slot button")).toHaveLength(1);
      expect(localStorage.getItem("fl:monitor:on")).toBe("0");
      expect(document.activeElement).toBe(more);
    }
    expect(snapshot).toHaveBeenCalledTimes(1);
    await unmount();
    expect(sizes.size).toBe(0);
  });

  it("late and replaced slot", async () => {
    const intervals = vi.spyOn(window, "setTimeout");
    const add = vi.spyOn(window, "addEventListener");
    const remove = vi.spyOn(window, "removeEventListener");
    const { container, rerender, unmount } = await mount(<><ResourceMonitor /></>);
    await act(async () => { await new Promise<void>((resolve) => requestAnimationFrame(() => resolve())); });
    expect(container.querySelector("button")).toBeNull();
    await rerender(<><ResourceMonitor /><div key="a" id="dock-slot" /></>);
    await settle();
    const first = button("monitor.popOut");
    await rerender(<><ResourceMonitor /><div key="b" id="dock-slot" /></>);
    await settle();
    expect(first.isConnected).toBe(false);
    await activate(button("monitor.popOut"), "mouse");
    await rerender(<><ResourceMonitor /></>);
    await settle();
    await activate(button("float.dock"), "touch");
    inWindow();
    expect(document.activeElement).toBe(button("float.dock"));
    await rerender(<><ResourceMonitor /><div id="dock-slot" /></>);
    await settle();
    expect(document.activeElement).toBe(button("monitor.popOut"));
    expect(localStorage.getItem("fl:monitor:on")).toBe("0");
    await activate(button("monitor.popOut"), "Enter");
    await activate(button("float.dock"), " ");
    expect(document.activeElement).toBe(button("monitor.popOut"));
    expect(container.querySelectorAll("button")).toHaveLength(1);
    expect(snapshot).toHaveBeenCalledTimes(1);
    expect(intervals.mock.calls.filter(([, delay]) => delay === 1000)).toHaveLength(1);
    expect(intervals).toHaveBeenCalledWith(expect.any(Function), 1000);
    await activate(button("monitor.popOut"), "touch");
    await unmount();
    expect(sizes.size).toBe(0);
    expect(vi.getTimerCount()).toBe(0);
    for (const [type, listener] of add.mock.calls) {
      if (["resize", UI_SCALE_EVENT, "blur", "pointerup", "pointermove", "pointercancel"].includes(type)) {
        expect(remove).toHaveBeenCalledWith(type, listener);
      }
    }
  });

  it("cold restore", async () => {
    restore('{"x":190,"y":99}');
    expect(190 * pageZoom()).toBe(285);
    expect((190 + 248) * pageZoom()).toBe(657);
    expect(657).toBeGreaterThan(window.innerWidth);
    const first = await mount(<ResourceMonitor />);
    const panel = inWindow();
    expect(panel.style.top).toBe("99px");
    const saved = localStorage.getItem("fl:monitor:pos")!;
    expect(JSON.parse(saved).x).toBe(parseFloat(panel.style.left));
    await first.unmount();
    await mount(<ResourceMonitor />);
    expect(inWindow().style.left).toBe(panel.style.left);
    expect(localStorage.getItem("fl:monitor:pos")).toBe(saved);
  });

  it("late focus", async () => {
    restore('{"x":190,"y":99}');
    const { container, rerender } = await mount(<><ResourceMonitor /><input /></>);
    await activate(button("float.dock"), "mouse");
    const other = container.querySelector("input")!;
    other.focus();
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    inWindow();
    await rerender(<><ResourceMonitor /><input /><div id="dock-slot" /></>);
    await settle();
    expect(button("monitor.popOut").parentElement?.id).toBe("dock-slot");
    expect(document.activeElement).toBe(other);
    expect(snapshot).toHaveBeenCalledTimes(2);
  });

  it("invalid storage", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    for (const saved of ["{", "null", '{"x":1e999,"y":4}', '{"x":-200,"y":-40}', '{"x":9000,"y":9999}']) {
      restore(saved);
      const { unmount } = await mount(<ResourceMonitor />);
      inWindow();
      await unmount();
    }
    expect(errors).toHaveBeenCalledWith(expect.stringContaining("position"), "monitor", expect.any(Error));
    vi.spyOn(window, "localStorage", "get").mockImplementation(() => { throw new Error("storage denied"); });
    await mount(<><ResourceMonitor /><div id="dock-slot" /></>);
    await activate(button("monitor.popOut"), "mouse");
    inWindow();
    await activate(button("float.dock"), "Enter");
    expect(document.activeElement).toBe(button("monitor.popOut"));
    expect(errors).toHaveBeenCalledWith(expect.stringContaining("saving"), "fl:monitor:on", expect.any(Error));
  });

  it("resize and content", async () => {
    viewport(1440, 900);
    restore('{"x":620.5,"y":462}');
    naturalHeight = 115;
    snapshot.mockResolvedValueOnce({ ...gpu, gpuName: "", totalRam: 0, totalVram: 0 })
      .mockResolvedValueOnce({ ...gpu, gpuName: "", totalVram: 0 });
    const { container } = await mount(<><button /><ResourceMonitor /></>);
    const other = container.querySelector("button")!;
    other.focus();
    const initial = container.querySelector(".glass-panel")!;
    expect(initial).not.toBeNull();
    expect(initial.textContent).not.toContain("VRAM");
    expect(initial.textContent).not.toContain("RAM");
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    const panel = inWindow();
    expect(panel.style.width).toBe("248px");
    expect(panel.style.left).toBe("620.5px");
    expect(panel.style.top).toBe("462px");
    expect(panel.textContent).not.toContain("VRAM");
    expect(document.activeElement).toBe(other);
    viewport(375, 812);
    inWindow();
    act(() => { setUiScale(100); });
    inWindow();
    const original = i18n.getResource("fr", "t", "monitor.power");
    const long = original.repeat(50);
    i18n.addResource("fr", "t", "monitor.power", long);
    try {
      await act(async () => {
        await i18n.changeLanguage("fr");
        await vi.advanceTimersByTimeAsync(1000);
      });
      expect(panel.textContent).toContain("VRAM");
      expect(panel.textContent).toContain(long);
      naturalHeight = 570;
      act(() => { sizes.get(panel)!(); });
      expect(parseFloat(inWindow().style.top)).toBeLessThan(300);
      expect(document.activeElement).toBe(other);
      viewport(375, 150);
      inWindow();
      const dock = button("float.dock");
      expect(dock.closest(".overflow-y-auto")).toBeNull();
      expect(panel.querySelector(".overflow-y-auto")?.textContent).toContain(long);
      act(() => { setUiScale(150); });
      inWindow();
    } finally {
      i18n.addResource("fr", "t", "monitor.power", original);
    }
  });

  it("pointer lifecycle", async () => {
    viewport(1440, 900);
    restore('{"x":100,"y":100}');
    const { unmount } = await mount(<><ResourceMonitor /><div id="dock-slot" /></>);
    const panel = inWindow();
    const handle = button("float.dock").previousElementSibling!;
    const capture = vi.fn();
    const release = vi.fn();
    Object.assign(handle, { setPointerCapture: capture, hasPointerCapture: () => true, releasePointerCapture: release });
    function pointer(type: string, x: number, y: number, init: PointerEventInit = {}) {
      const target = type === "pointerdown" || type === "lostpointercapture" ? handle : window;
      act(() => {
        target.dispatchEvent(new PointerEvent(type, {
          bubbles: true, pointerType: "touch", button: 0, isPrimary: true, pointerId: 1,
          clientX: x, clientY: y, ...init,
        }));
      });
    }
    pointer("pointerdown", 180, 165, { isPrimary: false });
    pointer("pointerdown", 180, 165, { button: 2 });
    expect(capture).not.toHaveBeenCalled();
    pointer("pointerdown", 180, 165);
    expect(capture).toHaveBeenCalledWith(1);
    pointer("pointermove", 900, 700, { pointerId: 2 });
    expect(panel.style.left).toBe("100px");
    pointer("pointermove", 480, 315);
    expect(panel.style.left).toBe("300px");
    expect(panel.style.top).toBe("200px");
    for (const x of [-200, 2000]) {
      for (const y of [-200, 1500]) {
        pointer("pointermove", x, y);
        const rect = inWindow().getBoundingClientRect();
        expect(x < 0 ? rect.left : window.innerWidth - rect.right).toBeLessThan(10);
        expect(y < 0 ? rect.top : window.innerHeight - rect.bottom).toBeLessThan(10);
      }
    }
    for (const type of ["pointercancel", "pointerup", "lostpointercapture"]) {
      pointer(type, 0, 0);
      const before = panel.style.cssText;
      pointer("pointermove", 250, 250);
      expect(panel.style.cssText).toBe(before);
      const rect = panel.getBoundingClientRect();
      pointer("pointerdown", rect.left + 20, rect.top + 10, { pointerType: "mouse" });
    }
    await act(async () => { button("float.dock").click(); });
    expect(release).toHaveBeenCalledTimes(4);
    expect(document.activeElement).toBe(button("monitor.popOut"));
    await unmount();
    expect(sizes.size).toBe(0);
  });
});
