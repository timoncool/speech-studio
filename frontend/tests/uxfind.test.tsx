// @vitest-environment happy-dom
import { act } from "react";
import { expect, it, vi } from "vitest";
import SearchReplace from "../src/components/speech/SearchReplace";
import type { Block } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    i18n: { language: "en" },
    t: (key: string, values?: Record<string, string>) =>
      values ? [key, ...Object.values(values)].join(" ") : key,
  }),
}));

async function setup(...texts: string[]) {
  const onReplace = vi.fn();
  const onJump = vi.fn();
  const onFound = vi.fn();
  const onClose = vi.fn();
  const render = (lines: string[]) => (
    <SearchReplace blocks={lines.map((text, index) => ({ id: String(index), text } as Block))}
      {...{ onReplace, onJump, onFound, onClose }} />
  );
  const { container, rerender } = await mount(render(texts));
  const button = (key: string) => Array.from(container.querySelectorAll("button"))
    .find(item => item.textContent === key || item.getAttribute("aria-label") === key)!;
  const click = (key: string) => act(async () => button(key).click());
  const type = (key: string, value: string) => act(async () => {
    const input = container.querySelector<HTMLInputElement>(`input[aria-label="search.${key}"]`)!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const dialog = () => container.querySelector('[role="alertdialog"]');
  return { container, button, click, type, dialog, onReplace, onJump, onFound,
    update: (...lines: string[]) => rerender(render(lines)) };
}

it("distinguishes invalid patterns from no matches and disables edits for both", async () => {
  const ui = await setup("one");
  await ui.click("search.regex");
  await ui.type("find", "(");
  expect(ui.container.textContent).toContain("search.badRegex");
  expect(ui.button("search.replaceAll").disabled).toBe(true);
  await ui.type("find", "two");
  expect(ui.container.textContent).toContain("search.count 0 0");
  expect(ui.button("search.replaceHere").disabled).toBe(true);
  expect(ui.button("search.next").disabled).toBe(true);
  expect(ui.button("search.replaceAll").disabled).toBe(true);
  expect(ui.onReplace).not.toHaveBeenCalled();
});

it("navigates individual literal hits and replaces only the current one", async () => {
  const ui = await setup("a. aX A.", "a.");
  await ui.type("find", "a.");
  await ui.type("replace", "b");
  expect(ui.container.textContent).toContain("search.count 3 2");
  await ui.click("search.next");
  expect(ui.container.textContent).toContain("2 / 3");
  expect(ui.container.querySelector("mark")?.textContent).toBe("A.");
  expect(ui.onJump).toHaveBeenLastCalledWith("0");
  await ui.click("search.replaceHere");
  expect(ui.onReplace).toHaveBeenCalledExactlyOnceWith({ "0": "a. aX b" });
  await ui.click("search.next");
  expect(ui.onJump).toHaveBeenLastCalledWith("1");
  expect(ui.onFound).toHaveBeenLastCalledWith(expect.any(RegExp), "1");
  await ui.click("search.next");
  expect(ui.container.textContent).toContain("1 / 3");
});

it("previews only changed blocks with case and captures, cancels and applies once", async () => {
  const ui = await setup("a1 a2", "A3", "b4", "a5");
  await ui.click("search.regex");
  await ui.click("search.case");
  await ui.type("find", "[ab]([0-9])");
  await ui.type("replace", "b$1");
  await ui.click("search.replaceAll");
  expect(ui.dialog()?.textContent).toContain("uxfind.preview 2");
  expect(ui.dialog()?.textContent).toContain('"a1 a2" → "b1 b2"');
  expect(ui.dialog()?.textContent).toContain('"a5" → "b5"');
  await ui.click("common.cancel");
  expect(ui.dialog()).toBeNull();
  expect(ui.onReplace).not.toHaveBeenCalled();
  await ui.click("search.replaceAll");
  await act(async () => {
    const apply = ui.button("uxfind.apply");
    apply.click();
    apply.click();
  });
  expect(ui.onReplace).toHaveBeenCalledExactlyOnceWith({ "0": "b1 b2", "3": "b5" });
  expect(ui.dialog()).toBeNull();
});

it.each(["find", "replace", "regex", "case", "text"])("invalidates the preview on %s changes", async key => {
  const ui = await setup("abc");
  await ui.type("find", "a");
  await ui.click("search.replaceAll");
  expect(ui.dialog()).not.toBeNull();
  if (key === "text") await ui.update("abcd");
  else if (key === "regex" || key === "case") await ui.click("search." + key);
  else await ui.type(key, "b");
  expect(ui.dialog()).toBeNull();
  expect(ui.onReplace).not.toHaveBeenCalled();
});

it("does not replace empty matches alongside visible ones", async () => {
  const ui = await setup("a b a");
  await ui.click("search.regex");
  await ui.type("find", "(a)|$");
  await ui.type("replace", "$1!");
  await ui.click("search.replaceAll");
  expect(ui.dialog()?.textContent).toContain("a! b a!");
  await ui.click("uxfind.apply");
  expect(ui.onReplace).toHaveBeenCalledExactlyOnceWith({ "0": "a! b a!" });
});
