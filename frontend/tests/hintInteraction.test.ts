import { act, createElement, type ComponentType, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useEscapeLayer } from "../src/lib/escape";
import { applyUiScale } from "../src/lib/uiScale";

const { default: Hint, Tip } = await vi.importActual<{
  default: ComponentType<{ text: string }>;
  Tip: ComponentType<{ text: string; children: ReactNode }>;
}>("../src/components/Hint");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("innerWidth", 375);
  vi.stubGlobal("innerHeight", 812);
  applyUiScale(150);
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
  vi.useRealTimers();
});

function fire(target: EventTarget, event: Event) {
  act(() => { target.dispatchEvent(event); });
}

function advance(ms: number) {
  act(() => { vi.advanceTimersByTime(ms); });
}

const touch = { bubbles: true, cancelable: true, pointerType: "touch" };

function tap(target: Element, focus?: HTMLElement) {
  fire(target, new PointerEvent("pointerdown", touch));
  fire(target, new Event("touchstart", touch));
  fire(target, new PointerEvent("pointerup", touch));
  fire(target, new Event("touchend", touch));
  fire(target, new MouseEvent("mouseover", { bubbles: true }));
  fire(target, new MouseEvent("mouseenter"));
  fire(target, new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
  if (focus) act(() => focus.focus());
  fire(target, new MouseEvent("mouseup", { bubbles: true }));
  fire(target, new PointerEvent("click", touch));
  fire(target, new MouseEvent("mouseout", { bubbles: true }));
  fire(target, new MouseEvent("mouseleave"));
  advance(800);
}

function tooltip(anchor: HTMLElement) {
  const tips = document.querySelectorAll<HTMLElement>('[role="tooltip"]');
  expect(tips).toHaveLength(1);
  expect(tips[0].parentElement).toBe(document.body);
  expect(anchor.getAttribute("aria-describedby")).toBe(tips[0].id);
  return tips[0];
}

function closed(anchor: HTMLElement) {
  expect(document.querySelector('[role="tooltip"]')).toBeNull();
  expect(anchor.hasAttribute("aria-describedby")).toBe(false);
}

it("toggles on successive SVG taps and dismisses only outside the hint and its portal", () => {
  const closeDialog = vi.fn();
  function Dialog() {
    useEscapeLayer(closeDialog);
    return createElement("div", { onClick: closeDialog },
      createElement("div", { role: "dialog", onClick: (event) => event.stopPropagation() },
        createElement(Hint, { text: "Explanation" })));
  }
  act(() => root.render(createElement(Dialog)));
  const dialog = container.querySelector<HTMLElement>('[role="dialog"]')!;
  const anchor = dialog.querySelector<HTMLElement>('[role="button"]')!;
  const icon = anchor.querySelector("svg")!;
  tap(icon, anchor);
  const popup = tooltip(anchor);
  tap(popup);
  expect(tooltip(anchor)).toBe(popup);
  tap(icon, anchor);
  closed(anchor);
  tap(icon, anchor);
  tooltip(anchor);
  tap(dialog);
  closed(anchor);
  expect(closeDialog).not.toHaveBeenCalled();
});

it("does not activate a hint on a cancelled touch or a scroll gesture", () => {
  act(() => root.render(createElement(Hint, { text: "Explanation" })));
  const anchor = container.querySelector<HTMLElement>('[role="button"]')!;
  const icon = anchor.querySelector("svg")!;
  for (const scroll of [false, true]) {
    fire(icon, new PointerEvent("pointerdown", touch));
    fire(icon, new Event("touchstart", touch));
    closed(anchor);
    if (scroll) fire(icon, new Event("touchmove", touch));
    fire(icon, new PointerEvent("pointercancel", touch));
    if (scroll) fire(container, new Event("scroll"));
    fire(icon, new Event(scroll ? "touchend" : "touchcancel", touch));
    advance(800);
    closed(anchor);
  }
  tap(anchor);
  tooltip(anchor);
  tap(anchor);
  closed(anchor);
});

it.each(["input", "select"])("does not activate a label's %s when tapping the question mark", (tag) => {
  const labelClick = vi.fn();
  const controlClick = vi.fn();
  act(() => root.render(createElement("label", { onClick: labelClick },
    createElement(Hint, { text: "Explanation" }),
    createElement(tag, { type: tag === "input" ? "checkbox" : undefined, onClick: controlClick }))));
  const anchor = container.querySelector<HTMLElement>('[role="button"]')!;
  tap(anchor.querySelector("svg")!, anchor);
  tooltip(anchor);
  expect(document.activeElement).toBe(anchor);
  expect(labelClick).not.toHaveBeenCalled();
  expect(controlClick).not.toHaveBeenCalled();
  if (tag === "input") expect(container.querySelector("input")!.checked).toBe(false);
});

it("leaves a wrapped button's tap intact and does not activate it from the popup", () => {
  const click = vi.fn();
  act(() => root.render(createElement(Tip, {
    text: "Explanation", children: createElement("button", { onClick: click }),
  })));
  const button = container.querySelector("button")!;
  const anchor = button.parentElement!;
  tap(button, button);
  expect(click).toHaveBeenCalledTimes(1);
  tap(tooltip(anchor));
  expect(click).toHaveBeenCalledTimes(1);
  act(() => button.blur());
  closed(anchor);
});

function move(from: Element, to: Element) {
  fire(from, new MouseEvent("mouseout", { bubbles: true, relatedTarget: to }));
  fire(to, new MouseEvent("mouseover", { bubbles: true, relatedTarget: from }));
}

it.each([
  ["Hint", "Hint"],
  ["Hint", "Tip"],
  ["Tip", "Hint"],
  ["Tip", "Tip"],
])("switches from a focused %s to a neighbouring %s without moving focus", (first, second) => {
  const closeDialog = vi.fn();
  function explanation(component: string, text: string) {
    return component === "Hint"
      ? createElement(Hint, { text })
      : createElement(Tip, { text, children: createElement("button") });
  }
  function Dialog() {
    useEscapeLayer(closeDialog);
    return createElement("div", { role: "dialog" }, explanation(first, "first"), explanation(second, "second"));
  }
  act(() => root.render(createElement(Dialog)));
  const [a, b] = Array.from(container.querySelectorAll<HTMLElement>('[role="dialog"] > span'));
  const focused = first === "Hint" ? a : a.querySelector("button")!;
  act(() => focused.focus());
  expect(tooltip(a).textContent).toBe("first");
  move(a, b);
  expect(tooltip(b).textContent).toBe("second");
  expect(a.hasAttribute("aria-describedby")).toBe(false);
  advance(800);
  expect(tooltip(b).textContent).toBe("second");
  expect(document.activeElement).toBe(focused);
  move(b, a);
  advance(800);
  expect(tooltip(a).textContent).toBe("first");
  expect(b.hasAttribute("aria-describedby")).toBe(false);
  move(a, b);
  fire(focused, new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  closed(b);
  expect(document.activeElement).toBe(focused);
  expect(closeDialog).not.toHaveBeenCalled();
  fire(focused, new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(closeDialog).toHaveBeenCalledTimes(1);
});

it.each([
  { component: "Hint", height: 32 },
  { component: "Hint", height: 900 },
  { component: "Tip", height: 32 },
  { component: "Tip", height: 900 },
])("$component keeps a $height px explanation readable across the gap in both directions", ({ component, height }) => {
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(height);
  const content = component === "Hint"
    ? createElement(Hint, { text: "Explanation" })
    : createElement(Tip, { text: "Explanation", children: createElement("button") });
  act(() => root.render(createElement("div", null, content, createElement("button"))));
  const anchor = container.querySelector("span")!;
  const gap = container.firstElementChild!.lastElementChild!;
  fire(anchor, new MouseEvent("mouseover", { bubbles: true }));
  const popup = tooltip(anchor);
  expect(popup.classList.contains("pointer-events-none")).toBe(false);
  expect(popup.classList.contains("overflow-auto")).toBe(height === 900);
  move(anchor, gap);
  advance(150);
  move(gap, popup);
  advance(800);
  expect(tooltip(anchor)).toBe(popup);
  if (height === 900) {
    popup.scrollTop = 100;
    fire(popup, new Event("scroll"));
    expect(tooltip(anchor).scrollTop).toBe(100);
  }
  move(popup, gap);
  advance(150);
  move(gap, anchor);
  advance(800);
  expect(tooltip(anchor)).toBe(popup);
  move(anchor, gap);
  advance(800);
  closed(anchor);
});

it.each(["Enter", " "])("keeps focus through mouseout, a single %j activation and Escape above a dialog", (key) => {
  const closeDialog = vi.fn();
  const parentKey = vi.fn();
  function Dialog() {
    useEscapeLayer(closeDialog);
    return createElement("div", { role: "dialog", onKeyDown: parentKey }, createElement(Hint, { text: "Explanation" }));
  }
  act(() => root.render(createElement(Dialog)));
  const anchor = container.querySelector<HTMLElement>('[role="button"]')!;
  act(() => anchor.focus());
  const popup = tooltip(anchor);
  fire(anchor, new MouseEvent("mouseout", { bubbles: true }));
  advance(800);
  expect(tooltip(anchor)).toBe(popup);
  const press = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  fire(anchor, press);
  fire(anchor, new KeyboardEvent("keydown", { key, bubbles: true, repeat: true }));
  fire(anchor, new KeyboardEvent("keyup", { key, bubbles: true }));
  expect(press.defaultPrevented).toBe(true);
  expect(parentKey).not.toHaveBeenCalled();
  closed(anchor);
  fire(anchor, new KeyboardEvent("keydown", { key, bubbles: true }));
  tooltip(anchor);
  fire(anchor, new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  closed(anchor);
  expect(document.activeElement).toBe(anchor);
  expect(closeDialog).not.toHaveBeenCalled();
  fire(anchor, new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(closeDialog).toHaveBeenCalledTimes(1);
});

it("clears a pending hover dismissal on Escape and unmount", () => {
  act(() => root.render(createElement(Hint, { text: "Explanation" })));
  const anchor = container.querySelector<HTMLElement>('[role="button"]')!;
  for (const escape of [true, false]) {
    fire(anchor, new MouseEvent("mouseover", { bubbles: true }));
    tooltip(anchor);
    const timers = vi.getTimerCount();
    move(anchor, document.body);
    expect(vi.getTimerCount()).toBeGreaterThan(timers);
    if (escape) fire(document.body, new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    else act(() => root.render(null));
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
    expect(vi.getTimerCount()).toBe(timers);
  }
});
