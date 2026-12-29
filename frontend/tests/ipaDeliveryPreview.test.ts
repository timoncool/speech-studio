// @vitest-environment happy-dom
import { act, createElement, createRef } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import IpaDeliveryPreview from "../src/components/speech/IpaDeliveryPreview";

vi.mock("../src/lib/api", () => ({ api: {}, BASE: "" }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

it("checks the live textarea for stale, split and overlapping IPA selections", async () => {
  const area = createRef<HTMLTextAreaElement>();
  const text = "а\u0301 кот кот";
  const onPronounce = vi.fn();
  const { container } = await mount(createElement("div", null,
    createElement("textarea", { ref: area, defaultValue: text }),
    createElement(IpaDeliveryPreview, { text, area, onPronounce }),
  ));
  const input = container.querySelector("input")!;
  const preview = async (start: number, end: number) => {
    area.current!.setSelectionRange(start, end);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "kot");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => container.querySelector("button")!.click());
  };
  area.current!.value = "аа кот кот";
  await preview(7, 10);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("speech.deliveryConflict");
  area.current!.value = text;
  await preview(0, 1);
  expect(container.querySelector("ruby")).toBeNull();
  await preview(7, 10);
  await preview(3, 6);
  expect(container.querySelectorAll("ruby")).toHaveLength(2);
  expect(container.querySelector('[role="alert"]')).toBeNull();
  await preview(4, 6);
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  expect(container.querySelectorAll("ruby")).toHaveLength(2);
  const aliases = container.querySelectorAll<HTMLInputElement>('input[aria-label="dict.say"]');
  const add = Array.from(container.querySelectorAll("button")).find(button => button.textContent === "dict.add")!;
  const setAlias = async (index: number, value: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(aliases[index], value);
      aliases[index].dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  await setAlias(0, 'x"><break/>');
  await setAlias(1, "второй");
  expect(add.disabled).toBe(true);
  for (const invalid of ["【音乐】", "【music", "music】", "**spoken**", "**spoken", "spoken**", "spo**ken"]) {
    await setAlias(0, invalid);
    expect(add.disabled).toBe(true);
    await act(async () => add.click());
    expect(onPronounce).not.toHaveBeenCalled();
  }
  await setAlias(0, "первый");
  area.current!.value = "аа кот кот";
  await act(async () => add.click());
  expect(onPronounce).not.toHaveBeenCalled();
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("speech.deliveryConflict");
  area.current!.value = text;
  await act(async () => add.click());
  expect(onPronounce.mock.calls).toEqual([['а\u0301 <sub alias="первый">кот</sub> <sub alias="второй">кот</sub>']]);
  const remove = Array.from(container.querySelectorAll("button")).find(button => button.textContent === "dict.remove")!;
  await act(async () => remove.click());
  expect(container.querySelectorAll("ruby")).toHaveLength(1);
  await act(async () => add.click());
  expect(onPronounce).toHaveBeenLastCalledWith('а\u0301 кот <sub alias="второй">кот</sub>');
});
