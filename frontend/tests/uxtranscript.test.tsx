// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import i18n from "i18next";
import ListenEditor from "../src/components/listening/ListenEditor";
import { clock, listenApi } from "../src/lib/listen";
import { mount } from "./support/mounted";

let textOnly = false;
const flush = vi.fn().mockResolvedValue(undefined);
const reload = vi.fn();
const track = vi.fn();
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn().mockResolvedValue(undefined) }));
vi.mock("../src/components/SourceNotes", () => ({ default: () => null }));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/lib/useSpeechProject", () => ({
  useListenProject() {
    const [project, edit] = useState({
      kind: "listening", name: "Test", duration: 20, settings: { engine: "parakeet" },
      made: textOnly ? null : { by: "Test" }, speakers: { a: "Alex", b: "Alex" },
      lines: ["one", "two", "three"].map((text, index) => {
        const start = index * 5;
        return { id: text, text, start, end: start + 2, speaker: index === 1 ? "b" : "a",
          hidden: false, words: [{ text, start, end: start + 2, cut: false }] };
      }),
    });
    return { project, edit, flushStrict: flush, trackJob: () => track, reload, isDiagnosticCurrent: () => false };
  },
}));

afterEach(() => {
  textOnly = false;
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

async function openEditor() {
  const transcribe = vi.spyOn(listenApi, "transcribe").mockResolvedValue({ job_id: "test-job" });
  const { container } = await mount(<ListenEditor pid="test" onBack={vi.fn()} onOpen={vi.fn()} />);
  const again = [...container.querySelectorAll("button")].find(button => button.textContent === i18n.t("listen.retranscribe"))!;
  const row = (index: number) => container.querySelector<HTMLElement>(`[data-line="${index}"]`)!;
  const dialog = () => container.querySelector<HTMLElement>('[role="alertdialog"]');
  return { container, transcribe, again, row, dialog };
}

async function click(button: HTMLElement) {
  await act(async () => { button.focus(); button.click(); });
}

async function key(target: EventTarget, value: string) {
  await act(async () => {
    target.dispatchEvent(new KeyboardEvent("keydown", { key: value, bubbles: true, cancelable: true }));
  });
}

async function enter(field: HTMLInputElement | HTMLTextAreaElement, value: string) {
  await act(async () => field.focus());
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await key(field, "Enter");
}

it("preserves a rename by ID and a manual correction when cancelling replacement under a filter", async () => {
  const { container, row, again, dialog, transcribe } = await openEditor();
  expect(dialog()).toBeNull();
  const [first, second] = container.querySelectorAll<HTMLInputElement>("input[title=Alex]");
  await enter(first, "Sam");
  await click(second.closest("span")!.querySelector("button")!);
  expect(row(1)).toBeNull();
  const edit = [...row(2).querySelectorAll("button")].find(button => button.getAttribute("aria-label")?.includes(i18n.t("listen.editLine")))!;
  expect(edit.getAttribute("aria-label")).toContain("Sam");
  await click(edit);
  await enter(row(2).querySelector("textarea")!, "corrected");
  await click(again);
  expect(dialog()?.textContent).toContain(i18n.t("uxtranscript.scope", { n: "3" }));
  const cancel = dialog()!.querySelector("button")!;
  expect(document.activeElement).toBe(cancel);
  await click(cancel);
  expect(dialog()).toBeNull();
  await click(again);
  await key(window, "Escape");
  expect(dialog()).toBeNull();
  expect(transcribe).not.toHaveBeenCalled();
  expect(flush).not.toHaveBeenCalled();
  expect(row(2).textContent).toContain("corrected");
  expect(row(2).querySelector("select")!.selectedOptions[0].textContent).toBe("Sam");
  expect(second.value).toBe("Alex");
});

it("starts recognition once only after affirmative confirmation", async () => {
  const { again, dialog, transcribe } = await openEditor();
  await click(again);
  expect(transcribe).not.toHaveBeenCalled();
  await click(dialog()!.querySelectorAll("button")[1]);
  expect(flush).toHaveBeenCalledOnce();
  expect(transcribe.mock.calls).toEqual([["test"]]);
  expect(track).toHaveBeenCalledWith("test-job");
  expect(reload).toHaveBeenCalledOnce();
});

it("seeks by original time and skips filtered words without stealing select keys", async () => {
  const { container, row } = await openEditor();
  const second = container.querySelectorAll("input[title=Alex]")[1];
  await click(second.closest("span")!.querySelector("button")!);
  const audio = container.querySelector("audio")!;
  await click([...row(2).querySelectorAll("button")].find(button => button.textContent === clock(10))!);
  expect(audio.currentTime).toBe(10);
  await key(row(2).querySelector("select")!, "ArrowLeft");
  expect(audio.currentTime).toBe(10);
  await key(container.querySelector("ol")!, "ArrowLeft");
  expect(audio.currentTime).toBe(0);
  await key(container.querySelector("ol")!, "ArrowRight");
  expect(audio.currentTime).toBe(10);
});

it("does not call imported quick text untranscribed when it has lines but no analysis metadata", async () => {
  textOnly = true;
  const { container, again } = await openEditor();
  expect(container.querySelector("header")!.textContent).not.toContain(i18n.t("listen.notYet"));
  expect(again).toBeDefined();
});
