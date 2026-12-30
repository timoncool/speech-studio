import "./support/initialLanguage";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import StressAudition from "../src/components/speech/StressAudition";
import type { SpeechProject } from "../src/lib/speech";
import type { AuthorStress } from "../src/lib/stressAudition";

vi.mock(import("react-i18next"), async original => ({
  ...await original(),
  useTranslation: (() => ({ t: (key: string) => key, i18n: { language: "en" } })) as never,
}));

const receipt = { pid: "p", bid: "b", take: 2, start: 3, end: 4, literal: "行", requested_pinyin: "xing2",
  lexical_hint: "xing2", assessment: { kind: "reading", pinyin: "hang4" } };
const reply = { rev: 8, pinyin_receipt: receipt };
function panel(request: AuthorStress, reload: () => void, n = 2, file = "a", revision = 8) {
  const block = { id: "b", text: "银行 行走", active: n, takes: [{ n, file, source: "stress", engine: "drama3", qc: null }] };
  const project = { chapters: [{ id: "c", blocks: [block] }] } as SpeechProject;
  return createElement(StressAudition, { request, reload, pid: "p", chapter: "c", bid: "b",
    installed: { project, revision, current: () => true } });
}

it("reopens the request separately from the private reading, then clears explicitly", async () => {
  const request = vi.fn().mockResolvedValueOnce(reply).mockResolvedValue({ rev: 9, pinyin_receipt: { ...receipt, assessment: null } });
  const reload = vi.fn();
  const { container, rerender } = await mount(panel(request, reload));
  expect(request).toHaveBeenCalledWith("p", "b", 8, "pinyin-receipt", { take: 2 });
  const personal = container.querySelector("fieldset")!;
  expect(personal.textContent).toContain("hang4");
  expect(personal.textContent).not.toContain("xing2");
  expect(container.textContent).toContain("xing2");
  expect(container.textContent).toContain("3–4");
  await act(async () => Array.from(personal.querySelectorAll("button")).find(b => b.textContent === "stressTrial.clear")!.click());
  expect(request).toHaveBeenLastCalledWith("p", "b", 8, "pinyin-assess", { take: 2, assessment: "clear" });
  expect(reload).toHaveBeenCalledOnce();
  await rerender(panel(request, reload, 2, "a", 9));
  expect(container.textContent).toContain("stressTrial.unheard");
  expect(container.textContent).not.toContain("hang4");
});

it("does not reload a different take on a late write acknowledgment", async () => {
  let acknowledge!: (value: unknown) => void;
  const request = vi.fn().mockResolvedValueOnce(reply)
    .mockReturnValueOnce(new Promise(resolve => { acknowledge = resolve; }))
    .mockResolvedValueOnce({ rev: 10, pinyin_receipt: { ...receipt, take: 3, assessment: null } });
  const reload = vi.fn();
  const { container, rerender } = await mount(panel(request, reload));
  await act(async () => Array.from(container.querySelectorAll("button")).find(b => b.textContent === "stressTrial.unsure")!.click());
  expect(request).toHaveBeenLastCalledWith("p", "b", 8, "pinyin-assess", { take: 2, assessment: "uncertain" });
  await rerender(panel(request, reload, 3, "b", 10));
  await act(async () => acknowledge({ rev: 9, pinyin_receipt: { ...receipt, assessment: { kind: "uncertain" } } }));
  expect(container.textContent).toContain("stressTrial.unheard");
  expect(container.textContent).not.toContain("stressTrial.unsaved");
  expect(reload).not.toHaveBeenCalled();
});

it("does not present the draft as saved on 409", async () => {
  const request = vi.fn().mockResolvedValueOnce(reply).mockRejectedValueOnce({ status: 409, error: "project_changed" });
  const reload = vi.fn();
  const { container } = await mount(panel(request, reload));
  const input = container.querySelector("input")!;
  await act(async () => {
    input.value = "xing4";
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => container.querySelector("button")!.click());
  expect(request).toHaveBeenLastCalledWith("p", "b", 8, "pinyin-assess", { take: 2, assessment: "reading", pinyin: "xing4" });
  expect(input.value).toBe("xing4");
  expect(container.textContent).toContain("hang4");
  expect(container.textContent).toContain("stressTrial.unsaved");
  expect(reload).not.toHaveBeenCalled();
});

it.each([[3, "a", 8], [2, "b", 8], [2, "a", 9]] as const)("drops late personal data on %s %s %s", async (n, file, rev) => {
  let finish!: (value: unknown) => void;
  const request = vi.fn().mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ rev, pinyin_receipt: { ...receipt, take: n, assessment: { kind: "uncertain" } } });
  const reload = vi.fn();
  const { container, rerender } = await mount(panel(request, reload));
  await rerender(panel(request, reload, n, file, rev));
  await act(async () => finish(reply));
  expect(container.textContent).toContain("stressTrial.unsure");
  expect(container.textContent).not.toContain("hang4");
});
