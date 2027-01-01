import "./support/initialLanguage";
import { act } from "react";
import i18n from "i18next";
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

async function openStats(firstResponse?: () => Promise<SpeakerStats>) {
  const request = vi.spyOn(listenApi, "stats").mockResolvedValue(stats);
  if (firstResponse) request.mockImplementationOnce(firstResponse);
  const onRename = vi.fn();
  const onClose = vi.fn();
  const onPreview = vi.fn();
  const ui = (refresh: number | undefined, name: string, saveError: string | null = null, pid = "p") =>
    <ListenStats pid={pid} refresh={refresh} speakers={{ "2": name, "7": "Alex" }}
      sampleFor={() => undefined} previewSpeaker={null} onPreview={onPreview} audioError={false}
      onRename={onRename} onClose={onClose} saveError={saveError} />;
  const { container, rerender, unmount } = await mount(ui(1, "Alex"));
  const fields = () => [...container.querySelectorAll<HTMLInputElement>("tbody input")];
  const retry = () => [...container.querySelectorAll("button")].find(button => button.textContent === i18n.t("r34stats.retry"));
  return { request, ui, rerender, unmount, onRename, onClose, onPreview, fields, container, retry };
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

it("shows the cause only in details and coalesces rapid retries while keeping focus inside", async () => {
  const { request, container, retry, fields, onRename, onPreview, onClose } =
    await openStats(async () => { throw new Error("stats offline"); });
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("r34stats.failed"));
  expect(container.querySelector("table")).toBeNull();
  const details = container.querySelector("details")!;
  expect(details.open).toBe(false);
  expect(details.querySelector("summary")?.textContent).toBe(i18n.t("r34stats.details"));
  expect(details.textContent).toContain("stats offline");
  let finish!: (result: SpeakerStats) => void;
  request.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const button = retry()!;
  await act(async () => {
    button.focus();
    button.click();
    button.click();
  });
  expect(request.mock.calls).toEqual([["p"], ["p"]]);
  expect(container.querySelector('[role="status"]')?.textContent).toBe(i18n.t("r34stats.loading"));
  expect(retry()).toBeUndefined();
  expect(document.activeElement?.getAttribute("aria-label")).toBe(i18n.t("a11y.close"));
  const heldEnter = new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true, cancelable: true });
  expect(document.activeElement!.dispatchEvent(heldEnter)).toBe(false);
  expect(heldEnter.defaultPrevented).toBe(true);
  await act(async () => finish(stats));
  expect(container.querySelector('[role="alert"], [role="status"], details')).toBeNull();
  expect(fields()).toHaveLength(2);
  expect(fields()[0].getAttribute("aria-label")).toBe(i18n.t("listen.speakerName") + ": Alex (7)");
  expect(onRename).not.toHaveBeenCalled();
  expect(onPreview).not.toHaveBeenCalled();
  expect(onClose).not.toHaveBeenCalled();
});

it("ignores the second click even if the retry already failed, then allows another attempt", async () => {
  const { request, retry, fields, container } = await openStats(async () => { throw new Error("offline"); });
  const time = vi.spyOn(Date, "now").mockReturnValue(1000);
  request.mockRejectedValueOnce(new Error("offline again"));
  await act(async () => retry()!.click());
  expect(container.querySelector("details")?.textContent).toContain("offline again");
  time.mockReturnValue(1100);
  await act(async () => retry()!.click());
  expect(request).toHaveBeenCalledTimes(2);
  expect(fields()).toHaveLength(0);
  time.mockReturnValue(2000);
  await act(async () => retry()!.click());
  expect(request).toHaveBeenCalledTimes(3);
  expect(fields()).toHaveLength(2);
});

it("allows keyboard disclosure immediately after a keyboard retry fails", async () => {
  const { request, retry, container, onClose } = await openStats(async () => { throw new Error("offline"); });
  vi.spyOn(Date, "now").mockReturnValue(1000);
  request.mockRejectedValueOnce(new Error("offline again"));
  const button = retry()!;
  button.focus();
  await press(button, "Enter");
  await act(async () => button.click());
  const close = document.activeElement!;
  expect(close.getAttribute("aria-label")).toBe(i18n.t("a11y.close"));
  await act(async () => {
    close.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true }));
  });
  const details = container.querySelector("details")!;
  const summary = details.querySelector("summary")!;
  expect(document.activeElement).toBe(summary);
  await act(async () => {
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    expect(summary.dispatchEvent(enter)).toBe(true);
    const click = new MouseEvent("click", { detail: 0, bubbles: true, cancelable: true });
    expect(summary.dispatchEvent(click)).toBe(true);
    // Model the browser's default disclosure action after the uncancelled keyboard click.
    details.open = true;
    details.dispatchEvent(new Event("toggle"));
  });
  expect(details.open).toBe(true);
  expect(details.querySelector<HTMLElement>('[role="region"]')?.tabIndex).toBe(0);
  expect(document.activeElement).toBe(summary);
  expect(request).toHaveBeenCalledTimes(2);
  expect(onClose).not.toHaveBeenCalled();
});

it("passes zoom and fullscreen to the app but isolates editor commands", async () => {
  const { container } = await openStats(async () => { throw new Error("offline"); });
  const summary = container.querySelector("summary")!;
  summary.focus();
  const received: string[] = [];
  const listener = (event: KeyboardEvent) => { received.push(event.key); };
  window.addEventListener("keydown", listener);
  try {
    for (const key of ["+", "-", "0", "F10", " ", "ArrowDown", "f", "z", "Z", "y"]) {
      const ctrlKey = !["F10", " ", "ArrowDown"].includes(key);
      const event = new KeyboardEvent("keydown", {
        code: /^[a-z]$/i.test(key) ? "Key" + key.toUpperCase() : key,
        key, ctrlKey, shiftKey: key === "Z" || key === "+", bubbles: true, cancelable: true,
      });
      expect(summary.dispatchEvent(event)).toBe(true);
    }
    expect(received).toEqual(["+", "-", "0", "F10"]);
  } finally {
    window.removeEventListener("keydown", listener);
  }
});

it("ignores a second click on the exposed scrim after retry shrinks the dialog", async () => {
  const { request, container, retry, onClose, onPreview } =
    await openStats(async () => { throw new Error("offline ".repeat(200)); });
  const details = container.querySelector("details")!;
  await act(async () => { details.open = true; });
  const scrim = container.querySelector('[role="dialog"]')!.parentElement!;
  const time = vi.spyOn(Date, "now").mockReturnValue(1000);
  let finish!: (result: SpeakerStats) => void;
  request.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const mouse = { bubbles: true, cancelable: true, clientX: 620, clientY: 270, detail: 1 };
  await act(async () => {
    const button = retry()!;
    button.focus();
    button.dispatchEvent(new MouseEvent("click", { ...mouse, detail: 1 }));
  });
  expect(details.isConnected).toBe(false);
  expect(container.querySelector('[role="status"]')?.textContent).toBe(i18n.t("r34stats.loading"));
  time.mockReturnValue(1100);
  await act(async () => {
    scrim.dispatchEvent(new MouseEvent("mousedown", mouse));
    scrim.dispatchEvent(new MouseEvent("click", { ...mouse, detail: 2 }));
  });
  expect(onClose).not.toHaveBeenCalled();
  expect(onPreview).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(2);
  await act(async () => finish(stats));
  time.mockReturnValue(2000);
  await act(async () => { scrim.dispatchEvent(new MouseEvent("click", mouse)); });
  expect(onClose).toHaveBeenCalledOnce();
});

it("keeps focus and player shortcuts inside when refresh removes the focused disclosure", async () => {
  const { request, ui, rerender, fields, container, onRename, onPreview, onClose } = await openStats();
  request.mockRejectedValueOnce(new Error("offline"));
  await rerender(ui(2, "Alex"));
  await typeName(fields()[0], "Sam");
  const summary = container.querySelector("summary")!;
  await act(async () => summary.focus());
  expect(document.activeElement).toBe(summary);
  expect(onRename.mock.calls).toEqual([["7", "Sam"]]);
  let finish!: (result: SpeakerStats) => void;
  request.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await rerender(ui(3, "Alex"));
  expect(summary.isConnected).toBe(false);
  const close = document.activeElement!;
  expect(close.getAttribute("aria-label")).toBe(i18n.t("a11y.close"));
  const player = vi.fn();
  window.addEventListener("keydown", player);
  try {
    await press(close, " ");
    expect(player).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener("keydown", player);
  }
  await act(async () => finish(stats));
  expect(document.activeElement).toBe(close);
  expect(onPreview).not.toHaveBeenCalled();
  expect(onClose).not.toHaveBeenCalled();
});

it("preserves a draft when the second physical click lands on the pending dialog", async () => {
  const { request, ui, rerender, fields, retry, container, onRename, onPreview, onClose } = await openStats();
  const input = fields()[0];
  await typeName(input, "Draft");
  request.mockRejectedValueOnce(new Error("offline"));
  await rerender(ui(2, "Alex"));
  let finish!: (result: SpeakerStats) => void;
  request.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  vi.spyOn(Date, "now").mockReturnValue(1000);
  const mouse = { bubbles: true, cancelable: true, clientX: 320, clientY: 250, detail: 1 };
  async function clickAtRetry(target: HTMLElement) {
    await act(async () => {
      if (target.dispatchEvent(new MouseEvent("mousedown", mouse))) input.blur();
      target.dispatchEvent(new MouseEvent("click", mouse));
    });
  }
  await clickAtRetry(retry()!);
  expect(retry()).toBeUndefined();
  await clickAtRetry(container.querySelector<HTMLElement>('[role="status"]')!);
  await clickAtRetry(container.querySelector<HTMLElement>('[role="dialog"]')!);
  expect(document.activeElement).toBe(input);
  await act(async () => finish(stats));
  expect(fields()[0].value).toBe("Draft");
  expect(request).toHaveBeenCalledTimes(3);
  expect(onRename).not.toHaveBeenCalled();
  expect(onClose).not.toHaveBeenCalled();
  expect(onPreview).not.toHaveBeenCalled();
});

it("lets the user inspect the error without committing the draft or triggering player shortcuts", async () => {
  const { request, ui, rerender, fields, container, onRename, onPreview } = await openStats();
  const input = fields()[0];
  await typeName(input, "Unfinished");
  request.mockRejectedValueOnce(new Error("offline ".repeat(200)));
  await rerender(ui(2, "Alex"));
  const details = container.querySelector("details")!;
  const summary = details.querySelector("summary")!;
  await act(async () => {
    const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
    if (summary.dispatchEvent(down)) summary.focus();
    summary.click();
  });
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe("Unfinished");
  expect(onRename).not.toHaveBeenCalled();
  await press(input, "Escape");
  async function toggle(open: boolean) {
    await act(async () => {
      details.open = open;
      details.dispatchEvent(new Event("toggle"));
    });
  }
  await toggle(false);
  summary.focus();
  await press(summary, "Tab");
  expect(document.activeElement).toBe(input);
  await toggle(true);
  await act(async () => summary.focus());
  const player = vi.fn();
  window.addEventListener("keydown", player);
  try {
    const space = new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true });
    summary.dispatchEvent(space);
    expect(space.defaultPrevented).toBe(false);
    await press(summary, "Tab");
    const region = details.querySelector<HTMLElement>('[role="region"]')!;
    expect(document.activeElement).toBe(region);
    expect(region.getAttribute("aria-label")).toBe(i18n.t("r34stats.details"));
    await press(region, "ArrowDown");
    await press(region, " ");
    expect(player).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener("keydown", player);
  }
  await toggle(false);
  summary.focus();
  await press(summary, "Tab");
  expect(document.activeElement).toBe(input);
  expect(onRename).not.toHaveBeenCalled();
  expect(onPreview).not.toHaveBeenCalled();
});

it("distinguishes empty success from waiting and ignores late requests after switching or closing", async () => {
  const { request, container, ui, rerender, unmount, fields, retry, onPreview } = await openStats();
  let finish!: (result: SpeakerStats) => void;
  request.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await rerender(ui(2, "Alex"));
  request.mockResolvedValueOnce({ ...stats, speakers: [] });
  await rerender(ui(undefined, "New", null, "other"));
  expect(fields()).toHaveLength(0);
  expect(request).toHaveBeenCalledTimes(2);
  await rerender(ui(1, "New", null, "other"));
  expect(request).toHaveBeenLastCalledWith("other");
  await act(async () => finish(stats));
  expect(container.querySelector('[role="status"]')?.textContent).toBe(i18n.t("r34stats.empty"));
  expect(container.querySelector('table, [role="alert"]')).toBeNull();
  expect(retry()).toBeUndefined();
  let fail!: (error: Error) => void;
  request.mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
  await rerender(ui(2, "New", null, "other"));
  expect(container.querySelector('[role="status"]')?.textContent).toBe(i18n.t("r34stats.loading"));
  await unmount();
  await act(async () => fail(new Error("late")));
  expect(container.childElementCount).toBe(0);
  expect(request).toHaveBeenCalledTimes(4);
  expect(onPreview).not.toHaveBeenCalled();
});

it("keeps the failed rename and focused draft separate from statistics retries", async () => {
  const { request, container, ui, rerender, fields, retry, onRename, onPreview } = await openStats();
  await typeName(fields()[1], "Lee");
  await press(fields()[1], "Enter");
  await rerender(ui(undefined, "Lee", "Save failed"));
  expect(retry()).toBeUndefined();
  expect(request).toHaveBeenCalledOnce();
  await typeName(fields()[0], "Draft");
  request.mockRejectedValueOnce(new Error("stats failed"));
  await rerender(ui(2, "Lee", "Save failed"));
  expect(container.querySelectorAll('[role="alert"]')).toHaveLength(2);
  await rerender(ui(undefined, "Lee", "Save failed"));
  expect(retry()!.disabled).toBe(true);
  await act(async () => retry()!.click());
  expect(request).toHaveBeenCalledTimes(2);
  request.mockRejectedValueOnce(new Error("still offline"));
  await rerender(ui(3, "Lee", "Save failed"));
  const button = retry()!;
  await act(async () => {
    const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
    if (button.dispatchEvent(down)) button.focus();
    button.click();
  });
  expect(request).toHaveBeenCalledTimes(4);
  expect(document.activeElement).toBe(fields()[0]);
  expect(fields().map(input => input.value)).toEqual(["Draft", "Lee"]);
  expect(container.querySelectorAll('[role="alert"]')).toHaveLength(1);
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("Save failed");
  expect(retry()).toBeUndefined();
  expect(onRename.mock.calls).toEqual([["2", "Lee"]]);
  expect(onPreview).not.toHaveBeenCalled();
});
