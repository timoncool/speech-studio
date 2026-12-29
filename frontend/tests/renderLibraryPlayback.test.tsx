import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
vi.hoisted(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response()));
});
import RenderLibrary from "../src/components/speech/RenderLibrary";
import i18n from "../src/lib/i18n";
import { BASE } from "../src/lib/api";
import { LAYER_OPENED } from "../src/lib/escape";

const revision = "a".repeat(64);
const file = "part/one #1.wav";
const path = BASE + "/projects/book/exports/part%2Fone%20%231.wav";
const pinned = path + "?render_rev=" + revision;
const row = { pid: "book", file, project: "Story", mtime: 100, bytes: 12, recipe: null };
const renders = [row, { ...row, file: "two.mp3" }];
const audios: HTMLAudioElement[] = [];
const operations: string[] = [];
const head = (status = 200, id = revision) => new Response(null, {
  status, headers: { "X-Speech-Render-Revision": id },
});
const check = vi.fn<() => Promise<Response>>();
const play = vi.fn<() => Promise<void>>();
const request = vi.fn(async (url: string, init: RequestInit) => {
  if (url.endsWith("/settings/ui-lang")) return new Response();
  if (url === BASE + "/renders") return Response.json({ renders });
  if (init.method === "HEAD") return check();
  if (url === path + "/save-as") return Response.json({ path: "saved.wav" });
  throw new Error(url);
});

class Media extends EventTarget {
  src = "";
  currentTime = 0;
  duration = NaN;
  readyState = 0;
  playbackRate = 1;
  constructor() {
    super();
    audios.push(this as unknown as HTMLAudioElement);
  }
  play() { operations.push("play"); return play(); }
  pause() { operations.push("pause"); }
  load() { operations.push("release"); }
  removeAttribute(name: string) { if (name === "src") this.src = ""; }
}

beforeEach(async () => {
  localStorage.clear();
  operations.length = audios.length = 0;
  request.mockClear();
  check.mockReset().mockImplementation(async () => head());
  play.mockReset().mockResolvedValue(undefined);
  vi.stubGlobal("fetch", request);
  vi.stubGlobal("Audio", Media);
  await i18n.changeLanguage("en");
  request.mockClear();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const ui = (find = "") => <RenderLibrary find={find} onOpen={vi.fn()} />;
const open = () => mount(ui());
const button = (index = 0) => document.querySelectorAll<HTMLButtonElement>("li > div:first-child > button:first-child")[index];
const click = (element: HTMLElement = button()) => act(async () => element.click());
const alert = () => document.querySelector('[role="alert"]')?.textContent;
const remember = () => click(document.querySelector<HTMLInputElement>('input[type="checkbox"]')!);
const current = () => audios[audios.length - 1];
const event = async (name: "playing" | "loadedmetadata" | "timeupdate" | "seeked" | "ended" | "error") => {
  const audio = current();
  await act(async () => { audio[`on${name}`]?.call(audio, new Event(name)); });
};
async function ready(duration = 2000) {
  Object.assign(current(), { duration, readyState: 1 });
  await event("loadedmetadata");
}
async function listen() {
  await click();
  await ready();
  await event("playing");
  current().currentTime = 1052;
  await event("timeupdate");
}
async function speed() {
  const select = document.querySelector("select")!;
  select.value = "1.5";
  await act(async () => { select.dispatchEvent(new Event("change", { bubbles: true })); });
}
function delayHead() {
  let resolve!: (response: Response) => void;
  check.mockImplementationOnce(() => new Promise<Response>(done => { resolve = done; }));
  return () => act(async () => resolve(head()));
}

it("transport", async () => {
  const { container } = await open();
  expect(audios).toHaveLength(0);
  expect(request).toHaveBeenCalledTimes(1);
  await listen();
  expect(request.mock.calls[1]).toEqual([path + "?render_probe=1", expect.objectContaining({ method: "HEAD", cache: "no-store" })]);
  expect(current().src).toBe(pinned);
  await click();
  expect(container.textContent).toContain("17:32");
  expect(operations).toEqual(["play", "pause"]);
  await speed();
  const slider = container.querySelector<HTMLInputElement>('input[type="range"]')!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, "1200");
  await act(async () => { slider.dispatchEvent(new Event("input", { bubbles: true })); });
  expect(current().currentTime).toBe(1200);
  await event("seeked");
  await click();
  expect(audios).toHaveLength(1);
  expect(current().playbackRate).toBe(1.5);
  expect(play).toHaveBeenCalledTimes(2);
  await event("ended");
  await click();
  expect(current().currentTime).toBe(0);
  expect(current().playbackRate).toBe(1.5);
  expect(request.mock.calls.every(([, init]) => !init.method || ["GET", "HEAD"].includes(init.method))).toBe(true);
  await click(container.querySelector<HTMLButtonElement>("button[title='part/one #1.wav']")!);
  expect(request.mock.calls.at(-1)).toEqual([path + "/save-as", expect.objectContaining({ method: "POST" })]);
  expect(container.textContent).toContain("saved.wav");
});

it("bookmark", async () => {
  const first = await open();
  await listen();
  await remember();
  await first.unmount();
  const key = "speech.render.position." + revision;
  expect(localStorage.getItem(key)).toBe("1052");
  const second = await open();
  expect(play).toHaveBeenCalledTimes(1);
  await click();
  expect(second.container.textContent).toContain("Resume");
  expect(audios).toHaveLength(1);
  await click();
  await ready();
  expect(current().currentTime).toBe(1052);
  await event("seeked");
  expect(play).toHaveBeenCalledTimes(2);
  await second.unmount();
  const third = await open();
  await click();
  await click(Array.from(third.container.querySelectorAll("button")).find(b => b.textContent === "From the start")!);
  expect(localStorage.getItem(key)).toBe("0");
  expect(current().currentTime).toBe(0);
  await event("playing");
  current().currentTime = 100;
  await event("timeupdate");
  await event("ended");
  expect(localStorage.getItem(key)).toBe("0");
});

it("replacement", async () => {
  const first = await open();
  await listen();
  await remember();
  await first.unmount();
  check.mockResolvedValueOnce(head(200, "b".repeat(64)));
  await open();
  await click();
  expect(current().src).toBe(path + "?render_rev=" + "b".repeat(64));
  expect(current().currentTime).toBe(0);
  expect(play).toHaveBeenCalledTimes(2);
});

it("storage", async () => {
  localStorage.setItem("speech.render.position." + revision, "broken");
  await open();
  await listen();
  expect(alert()).toContain("save");
  vi.stubGlobal("localStorage", { setItem() { throw new Error("quota"); } });
  await remember();
  expect(alert()).toContain("save");
  await click();
  await click();
  expect(play).toHaveBeenCalledTimes(2);
});

it("retry", async () => {
  await open();
  await listen();
  await speed();
  await event("error");
  expect(request.mock.calls[2][0]).toBe(pinned);
  expect(operations).toEqual(["play", "pause", "release"]);
  await ready();
  expect(current().currentTime).toBe(1052);
  await event("seeked");
  expect(current().playbackRate).toBe(1.5);
  await event("error");
  expect(play).toHaveBeenCalledTimes(2);
  expect(check).toHaveBeenCalledTimes(2);
  expect(alert()).toContain("temporarily");
});

it.each([[404, "missing"], [409, "replaced"], [423, "Import"], [503, "temporarily"], [200, "replaced"]] as const)("status %i", async (status, message) => {
  await open();
  await listen();
  check.mockResolvedValueOnce(head(status, "b".repeat(64)));
  await event("error");
  expect(alert()).toContain(message);
  expect(play).toHaveBeenCalledTimes(1);
  if (status === 409) expect(request.mock.calls.at(-1)?.[0]).toBe(BASE + "/renders");
});

it.each(["pause", "unmount", "filter", "timeout", "layer"])("cancel %s", async action => {
  const page = await open();
  await listen();
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const resolve = delayHead();
  await event("error");
  const signal = request.mock.calls.at(-1)![1].signal!;
  if (action === "pause") await click();
  if (action === "unmount") await page.unmount();
  if (action === "filter") await page.rerender(ui("two"));
  if (action === "layer") await act(async () => { window.dispatchEvent(new Event(LAYER_OPENED)); });
  if (action === "timeout") {
    await act(async () => { vi.advanceTimersByTime(5000); });
    expect(alert()).toContain("temporarily");
  }
  expect(signal.aborted).toBe(true);
  await resolve();
  expect(play).toHaveBeenCalledTimes(1);
});

it("ABA", async () => {
  await open();
  let reject!: (error: Error) => void;
  play.mockImplementationOnce(() => new Promise<void>((_, fail) => { reject = fail; }));
  await click();
  const old = current();
  const ended = old.onended!;
  await click(button(1));
  await click();
  await act(async () => {
    reject(new Error("late"));
    ended.call(old, new Event("ended"));
  });
  expect(operations).toEqual(["play", "pause", "release", "play", "pause", "release", "play"]);
  expect(button().title).toBe("Pause");
  expect(alert()).toBeUndefined();
});

it.each(["AbortError", "NotAllowedError", "NotSupportedError"])("reject %s", async name => {
  await open();
  play.mockRejectedValueOnce(new DOMException(name, name));
  await click();
  expect(play).toHaveBeenCalledTimes(1);
  expect(button().title).not.toBe("Pause");
  if (name !== "AbortError") expect(alert()).toBeTruthy();
});

it("duration", async () => {
  await open();
  await click();
  await ready(Infinity);
  expect(document.querySelector<HTMLInputElement>('input[type="range"]')!.disabled).toBe(true);
  expect(document.body.textContent).not.toContain("Infinity");
});

it("foreign", async () => {
  await open();
  await listen();
  current().src = "https://example.invalid" + new URL(pinned, window.location.href).pathname;
  await event("error");
  expect(check).toHaveBeenCalledTimes(1);
  expect(alert()).toContain("verify");
});

it("pending", async () => {
  const page = await open();
  await listen();
  await remember();
  await event("error");
  const slider = page.container.querySelector<HTMLInputElement>('input[type="range"]')!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, "1520");
  await act(async () => { slider.dispatchEvent(new Event("input", { bubbles: true })); });
  expect(current().currentTime).toBe(0);
  await ready();
  expect(current().currentTime).toBe(1520);
  await page.unmount();
  expect(localStorage.getItem("speech.render.position." + revision)).toBe("1052");
  expect(play).toHaveBeenCalledTimes(1);
});
