import "./support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ListenStats from "../src/components/listening/ListenStats";
import { listenApi, type SpeakerStats } from "../src/lib/listen";
import { mount } from "./support/mounted";

const stats: SpeakerStats = {
  duration: 10, talk_seconds: 8,
  speakers: ["7", "2"].map(speaker => ({
    speaker, name: "Alex", seconds: 4, share: 50, lines: 1, words: 6, wpm: 90, longest: 4,
  })),
};

afterEach(() => { vi.restoreAllMocks(); });

async function openStats() {
  const request = vi.spyOn(listenApi, "stats").mockResolvedValue(stats);
  const onRename = vi.fn();
  const onClose = vi.fn();
  const ui = (refresh: number, name: string, saveError: string | null = null) =>
    <ListenStats pid="p" refresh={refresh} speakers={{ "2": name, "7": "Alex" }}
      sampleFor={() => undefined} previewSpeaker={null} onPreview={vi.fn()} audioError={false}
      onRename={onRename} onClose={onClose} saveError={saveError} />;
  const { container, rerender } = await mount(ui(1, "Alex"));
  const fields = () => [...container.querySelectorAll<HTMLInputElement>("tbody input")];
  return { request, ui, rerender, onRename, onClose, fields, container };
}

async function typeName(input: HTMLInputElement, value: string) {
  await act(async () => input.focus());
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function press(target: EventTarget, key: string) {
  await act(async () => {
    target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  });
}

it("renames namesakes by speaker ID only once on Tab and Enter", async () => {
  const { fields, onRename } = await openStats();
  const [first, second] = fields();
  expect(first.value).toBe(second.value);
  await typeName(first, "  Sam  ");
  expect(onRename).not.toHaveBeenCalled();
  await press(first, "Tab");
  expect(document.activeElement).toBe(second);
  expect(onRename.mock.calls).toEqual([["7", "Sam"]]);
  await typeName(second, "Lee");
  await press(second, "Enter");
  await act(async () => second.blur());
  expect(onRename.mock.calls).toEqual([["7", "Sam"], ["2", "Lee"]]);
});

it("rejects blank names and cancels only the edit on the first Escape", async () => {
  const { fields, onRename, onClose } = await openStats();
  const [first] = fields();
  await typeName(first, "   ");
  await act(async () => first.blur());
  expect(first.value).toBe("Alex");
  await typeName(first, "Sam");
  await press(first, "Escape");
  expect(first.value).toBe("Alex");
  expect(onRename).not.toHaveBeenCalled();
  expect(onClose).not.toHaveBeenCalled();
  await press(window, "Escape");
  expect(onClose).toHaveBeenCalledTimes(1);
});

it("keeps a draft, current project name and save error across a late stats response", async () => {
  const { request, fields, ui, rerender, container, onRename } = await openStats();
  let finish!: (result: SpeakerStats) => void;
  request.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await rerender(ui(2, "Alex"));
  await typeName(fields()[0], "Draft");
  await rerender(ui(2, "Current", "Save failed"));
  await act(async () => finish({ ...stats, speakers: [...stats.speakers].reverse() }));
  expect(fields().map(input => input.value)).toEqual(["Current", "Draft"]);
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("Save failed");
  expect(onRename).not.toHaveBeenCalled();
});
