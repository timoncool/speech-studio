import { act } from "react";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import VoxTrainingPlayer from "../src/components/voices/VoxTrainingPlayer";
import type { VoxTrainingPlayerProps } from "../src/lib/voxTrainingPlayer";
import type {} from "../src/locales/additions/voxplayer";
import { mount } from "./support/mounted";

const pair = {
  pairId: "line-1",
  base: { id: "original", src: "/examples/base.wav", label: "Alex" },
  adapted: { id: "trained", src: `blob:${location.origin}/voice-7`, label: "Alex v7" },
};
const http = vi.fn().mockResolvedValue(new Response());
const running = new Set<HTMLMediaElement>();
const starts: { src: string; volume: number; at: number; audible: number }[] = [];
const audible = () => [...running].filter(item => !item.muted && item.volume > 0);

beforeAll(async () => {
  vi.stubGlobal("fetch", http);
  const { default: i18n } = await import("../src/lib/i18n");
  await i18n.changeLanguage("en");
  http.mockClear();
});

beforeEach(() => {
  running.clear();
  starts.length = 0;
  vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(function (this: HTMLMediaElement) {
    running.add(this);
    starts.push({ src: this.src, volume: this.volume, at: this.currentTime, audible: audible().length });
    return Promise.resolve();
  });
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(function (this: HTMLMediaElement) {
    running.delete(this);
  });
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
});

afterEach(() => {
  vi.restoreAllMocks();
  expect(http).not.toHaveBeenCalled();
  expect(starts.every(start => start.audible <= 1)).toBe(true);
});
afterAll(() => vi.unstubAllGlobals());

async function emit(audio: HTMLAudioElement, type: string) {
  await act(async () => { audio.dispatchEvent(new Event(type)); });
}

function pendingPlay() {
  let resolve!: () => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<void>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

async function metadata(audio: HTMLAudioElement, duration: number) {
  Object.defineProperty(audio, "duration", { configurable: true, value: duration });
  await emit(audio, "loadedmetadata");
}

async function change(slider: HTMLInputElement, value: number) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, String(value));
    slider.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function player() {
  const report = vi.fn();
  const view = await mount(<VoxTrainingPlayer {...pair} onSideChange={report} />);
  const { container } = view;
  const [a, b] = container.querySelectorAll("audio");
  const [base, adapted, play] = container.querySelectorAll("button");
  const [seek, volume] = container.querySelectorAll("input");
  const click = (button: HTMLButtonElement) => act(async () => button.click());
  const status = () => container.querySelector('[role="status"]')!.textContent;
  const alerts = () => [...container.querySelectorAll('[role="alert"]')].map(note => note.textContent);
  return { ...view, report, a, b, base, adapted, play, seek, volume, click, status, alerts };
}

it("Старт и уровень", async () => {
  const { a, b, base, adapted, play, seek, volume, click, status, report } = await player();
  expect(a.src).toBe(location.origin + pair.base.src);
  expect(b.src).toBe(pair.adapted.src);
  expect(base.textContent).toContain("Alex (without LoRA)");
  expect(adapted.textContent).toContain("Alex v7");
  expect(base.getAttribute("aria-pressed")).toBe("true");
  expect(play.getAttribute("aria-label")).toBe("Play");
  expect(seek.disabled).toBe(true);
  expect([a.muted, b.muted]).toEqual([true, true]);
  expect(report.mock.calls).toEqual([["base"]]);
  await change(volume, 0);
  await metadata(b, 45);
  expect(a.play).not.toHaveBeenCalled();
  await click(play);
  expect(status()).toBe("Starting playback…");
  expect(starts).toHaveLength(0);
  await metadata(a, 50);
  expect(starts).toEqual([{ src: a.src, at: 0, volume: 0, audible: 0 }]);
  expect([a.volume, b.volume]).toEqual([0, 0]);
  expect(status()).toBe("Playing");
  await click(adapted);
  expect(starts[1]).toEqual({ src: b.src, at: 0, volume: 0, audible: 0 });
  await change(volume, 0.35);
  expect([a.volume, b.volume]).toEqual([0.35, 0.35]);
  expect(audible()).toEqual([b]);
  b.currentTime = 4.25;
  await click(base);
  expect(starts[2]).toEqual({ src: a.src, at: 4.25, volume: 0.35, audible: 1 });
  expect([a.muted, b.muted]).toEqual([false, true]);
  expect(report.mock.calls).toEqual([["base"], ["adapted"], ["base"]]);
  expect(HTMLMediaElement.prototype.play).toHaveBeenCalledTimes(3);
});

it("Позиция и пауза", async () => {
  const { a, b, play, adapted, click, seek, status, container } = await player();
  await metadata(a, 40);
  await metadata(b, 60);
  await click(play);
  a.currentTime = 15.5;
  await emit(a, "timeupdate");
  expect(seek.value).toBe("15.5");
  expect(container.textContent).toContain("15.5 sec of 40 sec");
  await change(seek, 20);
  expect(a.currentTime).toBe(20);
  expect(starts).toHaveLength(1);
  a.currentTime = 21;
  await click(play);
  await click(adapted);
  expect(adapted.getAttribute("aria-pressed")).toBe("true");
  expect(b.currentTime).toBe(21);
  expect(status()).toBe("Paused");
  expect(audible()).toEqual([]);
  await change(seek, 22.5);
  await click(play);
  expect(starts[1].at).toBe(22.5);
  expect(audible()).toEqual([b]);
});

it.each([true, false])("Отложенный seek: пауза %s", async pause => {
  const { a, b, play, adapted, click, seek } = await player();
  await metadata(a, 40);
  await click(play);
  a.currentTime = 17;
  await click(adapted);
  expect(audible()).toEqual([]);
  expect(b.currentTime).toBe(0);
  expect(starts).toHaveLength(1);
  if (pause) await click(play);
  await emit(b, "timeupdate");
  await metadata(b, 50);
  expect(seek.value).toBe("17");
  expect(b.currentTime).toBe(17);
  expect(audible()).toEqual(pause ? [] : [b]);
  expect(starts).toHaveLength(pause ? 1 : 2);
});

it.each([[30, 50], [50, 30]])("Длина %i/%i", async (first, second) => {
  const { a, b, base, adapted, play, click, seek, status } = await player();
  const [short, long, toShort, toLong] = first < second ? [a, b, base, adapted] as const : [b, a, adapted, base] as const;
  await metadata(a, first);
  await metadata(b, second);
  await click(toLong);
  await click(play);
  long.currentTime = 40;
  await emit(long, "timeupdate");
  await emit(short, "ended");
  expect(seek.max).toBe("50");
  expect(seek.value).toBe("40");
  expect(audible()).toEqual([long]);
  await click(toShort);
  expect(seek.max).toBe("30");
  expect(short.currentTime).toBe(30);
  expect(status()).toBe("Playback finished");
  expect(audible()).toEqual([]);
  expect(starts).toHaveLength(1);
  await click(play);
  expect(short.currentTime).toBe(0);
  expect(audible()).toEqual([short]);
  await click(toLong);
  long.currentTime = 50;
  await emit(long, "ended");
  expect(seek.value).toBe("50");
  expect(audible()).toEqual([]);
  expect(play.getAttribute("aria-label")).toBe("Play");
});

it("Отказ обеих записей", async () => {
  const { a, b, adapted, base, play, click, alerts, report } = await player();
  await metadata(a, 10);
  await click(play);
  Object.defineProperty(b, "error", { value: { code: 3, message: "decode failure" } });
  await emit(b, "error");
  expect(alerts()[0]).toContain("Alex v7");
  expect(alerts()[0]).toContain("decode failure");
  expect(adapted.disabled).toBe(true);
  expect(audible()).toEqual([a]);
  await emit(a, "error");
  expect(audible()).toEqual([]);
  expect([base.disabled, play.disabled]).toEqual([true, true]);
  expect(alerts()).toHaveLength(2);
  expect(report.mock.calls).toEqual([["base"]]);
});

it("Явный выбор после ошибки", async () => {
  const { a, b, adapted, play, click, alerts, status } = await player();
  await metadata(a, 15);
  await metadata(b, 20);
  await click(play);
  a.currentTime = 8;
  await emit(a, "error");
  expect(status()).toBe("Playback failed");
  expect(alerts()[0]).toContain("without LoRA");
  expect(audible()).toEqual([]);
  await click(adapted);
  expect(starts).toHaveLength(1);
  await click(play);
  expect(starts[1]).toEqual({ src: b.src, at: 8, volume: 1, audible: 1 });
});

it("Повтор play", async () => {
  const { a, play, click, alerts } = await player();
  await metadata(a, 30);
  vi.mocked(a.play).mockRejectedValueOnce(new Error("permission denied"));
  await click(play);
  expect(alerts()[0]).toContain("permission denied");
  expect(a.muted).toBe(true);
  expect(play.disabled).toBe(false);
  await click(play);
  expect(alerts()).toEqual([]);
  expect(audible()).toEqual([a]);
});

it("Возврат A→B→A", async () => {
  const { a, b, base, adapted, play, click, alerts, status } = await player();
  await metadata(a, 30);
  await metadata(b, 50);
  const first = pendingPlay();
  const second = pendingPlay();
  vi.mocked(a.play).mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
  await click(play);
  a.currentTime = 5;
  await click(adapted);
  await click(base);
  expect(a.currentTime).toBe(5);
  await act(async () => {
    first.resolve();
    second.reject(new Error("late"));
  });
  expect(audible()).toEqual([a]);
  expect(status()).toBe("Playing");
  expect(alerts()).toEqual([]);
  expect(HTMLMediaElement.prototype.play).toHaveBeenCalledTimes(3);
});

it("Пауза до resolve", async () => {
  const { a, play, click, status } = await player();
  await metadata(a, 30);
  const pending = pendingPlay();
  vi.mocked(a.play).mockReturnValueOnce(pending.promise);
  await click(play);
  await click(play);
  await act(async () => {
    running.add(a);
    pending.resolve();
  });
  expect(running.size).toBe(0);
  expect(a.muted).toBe(true);
  expect(status()).toBe("Paused");
});

it.each([
  ["pairId", { pairId: "line-2" }],
  ["base.id", { base: { ...pair.base, id: "different" } }],
  ["base.src", { base: { ...pair.base, src: "/other.wav" } }],
  ["adapted.id", { adapted: { ...pair.adapted, id: "v8" } }],
  ["adapted.src", { adapted: { ...pair.adapted, src: "/v8.wav" } }],
] as const)("Замена %s", async (_, changeProps) => {
  const { a, b, play, click, rerender, container, status, alerts } = await player();
  const pending = pendingPlay();
  vi.mocked(a.play).mockReturnValueOnce(pending.promise);
  await metadata(a, 30);
  await click(play);
  await rerender(<VoxTrainingPlayer {...pair} {...changeProps} />);
  expect([a.muted, b.muted]).toEqual([true, true]);
  expect(HTMLMediaElement.prototype.pause).toHaveBeenCalledTimes(2);
  expect(HTMLMediaElement.prototype.load).toHaveBeenCalledTimes(2);
  expect(a.hasAttribute("src")).toBe(false);
  expect(b.hasAttribute("src")).toBe(false);
  const [nextA, nextB] = container.querySelectorAll("audio");
  expect(nextA).not.toBe(a);
  expect(nextB).not.toBe(b);
  const next = { ...pair, ...changeProps };
  expect(nextA.src).toBe(new URL(next.base.src, location.href).href);
  expect(nextB.src).toBe(new URL(next.adapted.src, location.href).href);
  await metadata(nextA, 21);
  await metadata(b, 18);
  await emit(a, "error");
  await act(async () => pending.resolve());
  expect(alerts()).toEqual([]);
  expect(status()).toBe("Paused");
  expect(HTMLMediaElement.prototype.play).toHaveBeenCalledOnce();
  expect(audible()).toEqual([]);
});

it("Размонтирование при звуке", async () => {
  const { a, b, play, click, rerender, unmount, container, report } = await player();
  await metadata(a, 30);
  await click(play);
  await rerender(<VoxTrainingPlayer {...pair} base={{ ...pair.base, label: "Renamed" }} onSideChange={report} />);
  expect(container.textContent).toContain("Renamed");
  expect(report).toHaveBeenCalledOnce();
  expect(audible()).toEqual([a]);
  await unmount();
  expect(running.size).toBe(0);
  expect([a.muted, b.muted]).toEqual([true, true]);
  expect([a.hasAttribute("src"), b.hasAttribute("src")]).toEqual([false, false]);
});

it("Уход до metadata", async () => {
  const { a, b, play, click, unmount } = await player();
  await click(play);
  await unmount();
  await metadata(a, 45);
  await metadata(b, 50);
  expect(a.play).not.toHaveBeenCalled();
  expect(HTMLMediaElement.prototype.pause).toHaveBeenCalledTimes(2);
  expect(a.hasAttribute("src")).toBe(false);
});

it("Некорректная длительность", async () => {
  for (const length of [0, -2, NaN, Infinity]) {
    const { a, b, play, click, alerts, adapted, seek, unmount } = await player();
    await click(play);
    await metadata(a, length);
    expect(alerts()[0]).toContain("invalid duration");
    expect(play.disabled).toBe(true);
    expect(seek.disabled).toBe(true);
    expect(starts).toHaveLength(0);
    await metadata(b, 30);
    await click(adapted);
    expect(play.disabled).toBe(false);
    await unmount();
  }
  const { a, play, click, alerts } = await player();
  await metadata(a, 20);
  await click(play);
  Object.defineProperty(a, "duration", { value: Infinity });
  await emit(a, "durationchange");
  expect(audible()).toEqual([]);
  expect(alerts()[0]).toContain("invalid duration");
  expect(play.disabled).toBe(true);
});

it("Неверная пара", async () => {
  const invalid: VoxTrainingPlayerProps[] = [
    { ...pair, pairId: " " },
    { ...pair, base: { ...pair.base, id: "" } },
    { ...pair, adapted: { ...pair.adapted, label: " " } },
    { ...pair, adapted: { ...pair.adapted, id: pair.base.id } },
    ...["", pair.base.src, location.origin + "/examples/../examples/base.wav#t=2",
      "https://example.net/audio", "//example.net/test", "file:///voice.wav", "blob:https://example.net/voice",
      "data:audio/wav;base64,YQ==", "http://["].map(src => ({ ...pair, adapted: { ...pair.adapted, src } })),
  ];
  for (const props of invalid) {
    const { container, unmount } = await mount(<VoxTrainingPlayer {...props} />);
    expect(container.querySelector('[role="alert"]')).not.toBeNull();
    expect(container.querySelector("audio,button")).toBeNull();
    await unmount();
  }
});
