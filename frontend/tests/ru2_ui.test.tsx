// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import { spliceChars, stressDoubts, type StressWord } from "../src/lib/speech";
import { api, type Selection } from "../src/lib/api";
import RuAccentV2 from "../src/components/setup/RuAccentV2";
import { StressReview } from "../src/components/speech/BlockRow";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string, args?: { size: string }) => args?.size || key, i18n: { language: "en" } }),
}));

const host = document.createElement("div");
document.body.append(host);
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
let root = createRoot(host);
afterEach(() => {
  act(() => root.unmount());
  root = createRoot(host);
  vi.restoreAllMocks();
});

const word: StressWord = { start: 5, end: 11, word: "З+амок", source: "model", doubt: true };

test("keeps uncertain single readings for review, never overrides manual stress", () => {
  const manual: StressWord = { ...word, source: "manual", yo_choice: "замок" };
  expect(stressDoubts([manual, word])).toEqual([word]);
  expect(spliceChars("М+ой З+амок", word.start, word.end, "Зам+ок")).toBe("М+ой Зам+ок");
});

const components = ["small", "stress-small", "patch", "dictionary", "medium", "large", "stress-big"]
  .map((part, index) => ({ id: "ruaccent2-" + part, size: 1000 + index, installed: true }));

test("does not download or activate incomplete or unsupported packages", () => {
  const save = vi.spyOn(api, "setSelection");
  const download = vi.spyOn(api, "setupDownload");
  act(() => root.render(<RuAccentV2 components={components.filter(c => c.id !== "ruaccent2-patch")}
    disabled={false} selection={{}} reload={vi.fn()} />));
  const select = host.querySelector("select")!;
  expect(select.value).toBe("v1");
  expect(Array.from(select.options, option => option.disabled)).toEqual([false, true, true, true]);
  expect(host.querySelector('[role="status"]')?.textContent).toBe("ru2.install");
  expect(save).not.toHaveBeenCalled();
  expect(download).not.toHaveBeenCalled();
});

test("retries a failed selection and reopens with the confirmed version and dictionary", async () => {
  let selection: Selection = {ruaccent_version:"v1"};
  const save = vi.spyOn(api, "setSelection").mockRejectedValueOnce(new Error("write failed"))
    .mockImplementation(async (key, value) => {
      selection = { ...selection, [key]: value };
      return selection;
    });
  const render = () => root.render(<RuAccentV2 components={components} disabled={false}
    selection={selection} reload={async () => render()} />);
  act(render);
  const select = host.querySelector("select")!;
  expect(select.options[1].textContent).toContain("3,003");
  const choose = () => {
    select.focus();
    select.value = "v2";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  };
  await act(async () => choose());
  expect(host.querySelector('[role="alert"]')?.textContent).toBe("write failed");
  expect(select.value).toBe("v1");
  await act(async () => choose());
  expect(save).toHaveBeenLastCalledWith("ruaccent_version", "v2");
  expect(host.querySelector('[role="alert"]')).toBeNull();
  await act(async () => host.querySelector("input")!.click());
  expect(save).toHaveBeenLastCalledWith("ruaccent_dictionary", "1");
  act(() => root.render(null));
  act(render);
  expect(host.querySelector("select")!.value).toBe("v2");
  expect(host.querySelector("input")!.checked).toBe(true);
});

test("shows variant confidence and selects the original word with its case preserved", () => {
  const pick = vi.fn();
  const variant: StressWord = { ...word, source: "homograph", variants: [["з+амок", 0.78], ["зам+ок", 0.22]] };
  act(() => root.render(<StressReview doubts={[variant]} pick={pick} disabled={false} />));
  const choice = host.querySelector<HTMLButtonElement>('button[aria-pressed="false"]')!;
  expect(choice.textContent).toContain("22%");
  choice.focus();
  expect(document.activeElement).toBe(choice);
  choice.click();
  expect(pick).toHaveBeenCalledWith(variant, "Зам+ок");
  act(() => root.render(<StressReview doubts={[word]} pick={pick} disabled={false} />));
  host.querySelector<HTMLButtonElement>('button[aria-pressed="false"]')!.click();
  expect(pick).toHaveBeenLastCalledWith(word, "Зам+ок");
});

test("uses the largest complete package by default and keeps an explicit choice", () => {
  const render = (selection:Selection) => act(()=>root.render(<RuAccentV2 components={components} disabled={false} selection={selection} reload={vi.fn()}/>));
  render({});
  expect(host.querySelector("select")!.value).toBe("large");
  expect(host.querySelector("input")!.checked).toBe(true);
  expect([...host.querySelectorAll("option")].every(o=>!o.disabled)).toBe(true);
  render({ruaccent_version:"medium"});
  expect(host.querySelector("select")!.value).toBe("medium");
});
