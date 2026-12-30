import "./support/initialLanguage";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import StressAudition from "../src/components/speech/StressAudition";
import type { SpeechProject } from "../src/lib/speech";

vi.mock(import("react-i18next"), async original => ({
  ...await original(),
  useTranslation: (() => ({ t: (key: string) => key, i18n: { language: "en" } })) as never,
}));

const source = "𠮷\r\n银行 行走 行\uFE00";
const base = { rev: 7, block_id: "b", take: 1, source, reason: null, method: "zh-pinyin/1" };
const words = [4, 6, 9].map(start => ({ start, end: start + 1, literal: "行", lexical_hint: start === 4 ? "hang2" : "xing2", reason: null }));
const project = { chapters: [{ id: "c", blocks: [{ id: "b", text: source, active: 1, takes: [{ n: 1, file: "a", source: "synth" }] }] }] } as SpeechProject;
const props = { pid: "p", chapter: "c", bid: "b", installed: { project, revision: 7, current: () => true }, reload: vi.fn() };

it("selects only the second scalar occurrence, previews and explicitly adopts", async () => {
  const engine_text = "𠮷\r\n银行 <|phoneme_start|>hang2<|phoneme_end|>走 行\uFE00";
  const request = vi.fn().mockResolvedValueOnce({ ...base, words })
    .mockResolvedValueOnce({ ...base, engine_text, lexical_hint: "xing2", preview_token: "token" })
    .mockResolvedValueOnce({ status: "ready", candidate: { engine_text } })
    .mockResolvedValueOnce({ audio: "YQ==" }).mockResolvedValueOnce({ status: "adopted", take: 2 });
  const { container } = await mount(createElement(StressAudition, { ...props, request }));
  const click = async (key: string) => act(async () => {
    Array.from(container.querySelectorAll("button")).find(b => b.textContent === "stressTrial." + key)!.click();
  });
  const choices = container.querySelectorAll<HTMLButtonElement>("button[data-start]");
  expect(choices).toHaveLength(2);
  await act(async () => choices[1].click());
  const input = container.querySelector("input")!;
  expect(input.value).toBe("");
  for (const value of ["xing2zou3", "xing0", "hang2"]) {
    await act(async () => {
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    if (value !== "hang2") await click("preview");
    expect(request).toHaveBeenCalledTimes(1);
  }
  await click("preview");
  expect(request).toHaveBeenLastCalledWith("p", "b", 7, "preview", { take: 1, selection: { start: 6, end: 7, literal: "行", pinyin: "hang2" } });
  expect(container.textContent).toContain(engine_text);
  expect(container.textContent).toContain("xing2");
  await click("render");
  expect(container.querySelectorAll("audio")).toHaveLength(2);
  expect(props.reload).not.toHaveBeenCalled();
  await click("adopt");
  expect(request).toHaveBeenLastCalledWith("p", "b", 7, "adopt", { preview_token: "token" });
  expect(props.reload).toHaveBeenCalledOnce();
});

it("rejects a server refusal and a preview that marks the other occurrence", async () => {
  const request = vi.fn().mockResolvedValueOnce({ ...base, words })
    .mockRejectedValueOnce("invalid_pinyin")
    .mockResolvedValueOnce({ ...base, lexical_hint: "xing2", preview_token: "wrong",
      engine_text: source.replace("行", "<|phoneme_start|>xing2<|phoneme_end|>") });
  const { container } = await mount(createElement(StressAudition, { ...props, request }));
  await act(async () => container.querySelector<HTMLButtonElement>('[data-start="6"]')!.click());
  const input = container.querySelector("input")!;
  for (const value of ["zz2", "xing2"]) {
    await act(async () => {
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => Array.from(container.querySelectorAll("button")).find(b => b.textContent === "stressTrial.preview")!.click());
    expect(container.querySelector('[role="alert"]')?.textContent).toBe("stressTrial.rejected");
    expect(container.textContent).not.toContain("stressTrial.render");
  }
  expect(request).toHaveBeenCalledTimes(3);
});

it("does not offer an unsupported combination", async () => {
  const request = vi.fn().mockResolvedValue({ ...base, reason: "missing_contract", words });
  const { container } = await mount(createElement(StressAudition, { ...props, request }));
  expect(container.querySelector("input,button[data-start]")).toBeNull();
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
});

it("converts the selected Russian vowel offset to a zero-based ordinal and cancels without adoption", async () => {
  const text = "замок";
  const ru = { ...base, source: text, method: undefined };
  const occurrence = { start: 0, end: 5, literal: text };
  const request = vi.fn().mockResolvedValueOnce({ ...ru, words: [{ ...occurrence, vowels: [1, 3], reason: null }] })
    .mockResolvedValueOnce({ ...ru, method: "supertonic", engine_text: "зам+ок", preview_token: "ru" })
    .mockResolvedValueOnce({ status: "cancelled" });
  const book = structuredClone(project);
  book.chapters[0].blocks[0].text = text;
  const { container } = await mount(createElement(StressAudition, {
    ...props, request, installed: { ...props.installed, project: book },
  }));
  await act(async () => container.querySelector("button")!.click());
  await act(async () => container.querySelectorAll("button")[2].click());
  await act(async () => container.querySelectorAll("button")[3].click());
  expect(request).toHaveBeenLastCalledWith("p", "b", 7, "preview", { take: 1, selection: { ...occurrence, vowel: 1 } });
  await act(async () => Array.from(container.querySelectorAll("button")).find(b => b.textContent === "stressTrial.cancel")!.click());
  expect(request).toHaveBeenLastCalledWith("p", "b", 7, "cancel", { preview_token: "ru" });
  expect(container.querySelector("button")!.disabled).toBe(false);
});
