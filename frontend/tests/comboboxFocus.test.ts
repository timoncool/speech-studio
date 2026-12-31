import { act, createElement, useState, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useEscapeLayer } from "../src/lib/escape";

const options = [
  { value: "en", label: "Emma" },
  { value: "disabled", label: "Alan", disabled: true },
  { value: "ru", label: "Alina" },
];
const { default: Combobox } = await vi.importActual<{
  default: ComponentType<{
    value: string;
    label: string;
    options: typeof options;
    onChange: (value: string) => void;
    inputClassName?: string;
  }>;
}>("../src/components/Combobox");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const changed = vi.fn();
const closeDialog = vi.fn();
let container: HTMLDivElement;
let root: Root;
let input: HTMLInputElement;
let before: HTMLInputElement;
let after: HTMLInputElement;

function Dialog() {
  useEscapeLayer(closeDialog);
  const [value, setValue] = useState("en");
  return createElement("div", { role: "dialog" },
    createElement("input"),
    createElement(Combobox, {
      options, value, label: "Voice", inputClassName: "w-full px-2",
      onChange(next: string) {
        changed(next);
        setValue(next);
      },
    }),
    createElement("input"),
  );
}

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  act(() => root.render(createElement(Dialog)));
  [before, input, after] = Array.from(container.querySelectorAll("input"));
  act(() => input.focus());
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.resetAllMocks();
});

function fire(target: HTMLElement, event: Event) {
  act(() => { target.dispatchEvent(event); });
  return event;
}

function key(key: string, shiftKey = false) {
  return fire(input, new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true }));
}

function type(text: string) {
  const next = input.value.slice(0, input.selectionStart!) + text + input.value.slice(input.selectionEnd!);
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  setValue.call(input, next);
  fire(input, new InputEvent("input", { bubbles: true, data: text, inputType: "insertText" }));
}

function list() {
  const popup = document.getElementById(input.getAttribute("aria-controls")!)!;
  expect(popup.parentElement).toBe(document.body);
  expect(input.getAttribute("aria-expanded")).toBe("true");
  return popup;
}

function expectClosed(label: string) {
  expect(document.querySelector('[role="listbox"]')).toBeNull();
  expect(input.getAttribute("aria-expanded")).toBe("false");
  expect(input.hasAttribute("aria-activedescendant")).toBe(false);
  expect(input.value).toBe(label);
}

it("cancels only the filter on first Escape and passes the next Escape to the dialog", () => {
  type("al");
  key("ArrowDown");
  key("Escape");
  expectClosed("Emma");
  expect(document.activeElement).toBe(input);
  expect(changed).not.toHaveBeenCalled();
  expect(closeDialog).not.toHaveBeenCalled();
  key("Escape");
  expect(closeDialog).toHaveBeenCalledTimes(1);
});

it("reopens with arrows, skips disabled options and commits once without losing focus", () => {
  type("ali");
  key("Escape");
  expect(document.activeElement).toBe(input);
  key("ArrowDown");
  expect(input.value).toBe("");
  const rows = list().querySelectorAll('[role="option"]');
  expect(rows).toHaveLength(3);
  expect(input.getAttribute("aria-activedescendant")).toBe(rows[2].id);
  key("Enter");
  expectClosed("Alina");
  expect(document.activeElement).toBe(input);
  expect(changed).toHaveBeenCalledExactlyOnceWith("ru");
  act(() => input.click());
  expect(input.value).toBe("");
  expect(list().querySelector('[aria-selected="true"]')?.textContent).toBe("Alina");
});

it("starts a fresh filter over the displayed label after both Escape and Enter", () => {
  key("Escape");
  type("al");
  expect(input.value).toBe("al");
  expect(list().querySelectorAll('[role="option"]')).toHaveLength(2);
  key("Enter");
  expectClosed("Alina");
  expect(changed).toHaveBeenCalledExactlyOnceWith("ru");
  type("em");
  expect(input.value).toBe("em");
  expect(list().textContent).toBe("Emma");
});

it.each([false, true])("allows Tab (shift=%s) and cancels only on actual focus transfer", (shift) => {
  type("ali");
  expect(key("Tab", shift).defaultPrevented).toBe(false);
  expect(list().isConnected).toBe(true);
  const neighbor = shift ? before : after;
  act(() => neighbor.focus());
  expect(document.activeElement).toBe(neighbor);
  expectClosed("Emma");
  expect(changed).not.toHaveBeenCalled();
});

it("keeps the portal mounted through pointer down and selects on click", () => {
  const option = list().querySelectorAll<HTMLElement>('[role="option"]')[2];
  fire(option, new PointerEvent("pointerdown", { bubbles: true }));
  const down = fire(option, new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
  expect(down.defaultPrevented).toBe(true);
  expect(option.isConnected).toBe(true);
  expect(changed).not.toHaveBeenCalled();
  act(() => option.click());
  expectClosed("Alina");
  expect(changed).toHaveBeenCalledExactlyOnceWith("ru");
});

it("cancels on an outside press without committing", () => {
  type("ali");
  fire(document.body, new MouseEvent("mousedown", { bubbles: true }));
  expectClosed("Emma");
  expect(changed).not.toHaveBeenCalled();
});

it("does not reclaim focus moved by the change handler", () => {
  changed.mockImplementationOnce(() => after.focus());
  key("ArrowDown");
  key("Enter");
  expectClosed("Alina");
  expect(document.activeElement).toBe(after);
});


it("shows a noninteractive directional indicator without taking the input gutter or a tab stop", () => {
  const wrapper = input.parentElement!;
  const icon = wrapper.querySelector("svg")!;
  expect(icon.getAttribute("aria-hidden")).toBe("true");
  expect(icon.classList.contains("pointer-events-none")).toBe(true);
  expect(icon.classList.contains("rotate-180")).toBe(true);
  expect(input.classList.contains("px-2")).toBe(true);
  expect(input.classList.contains("!pr-8")).toBe(true);
  expect(wrapper.querySelectorAll("button, [tabindex]")).toHaveLength(0);
  expect(document.activeElement).toBe(input);
  key("Escape");
  expect(icon.classList.contains("rotate-180")).toBe(false);
  expectClosed("Emma");
  expect(document.activeElement).toBe(input);
  key("ArrowDown");
  expect(icon.classList.contains("rotate-180")).toBe(true);
  key("Enter");
  expect(icon.classList.contains("rotate-180")).toBe(false);
  expectClosed("Alina");
  expect(document.activeElement).toBe(input);
});
