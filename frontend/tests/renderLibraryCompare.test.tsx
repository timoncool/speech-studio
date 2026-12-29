import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
vi.hoisted(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response()));
});
import RenderLibrary from "../src/components/speech/RenderLibrary";
import i18n from "../src/lib/i18n";
import { BASE } from "../src/lib/api";

const file = "chapter/final #1.wav";
const renders = ["alpha", "beta", "gamma"].map(pid => ({
  pid, project: pid + " story", file, bytes: 22, mtime: 111, recipe: "private.json",
}));
const path = (pid: string) => BASE + "/projects/" + pid + "/exports/chapter%2Ffinal%20%231.wav";
const revision = (pid: string) => pid === "gamma" ? "c".repeat(64) : pid[0].repeat(64);
const pinned = (pid: string) => path(pid) + "?render_rev=" + revision(pid);
const head = (id: string, status = 200) => new Response(null, { status, headers: { "X-Speech-Render-Revision": id } });
const probe = vi.fn(async (pid: string) => head(revision(pid)));
const request = vi.fn(async (url: string, init: RequestInit) => {
  if (url.endsWith("/settings/ui-lang")) return new Response();
  if (url === BASE + "/renders") return Response.json({ renders });
  const row = renders.find(({ pid }) => url === path(pid) + "?render_probe=1" || url === pinned(pid));
  if (row && init.method === "HEAD" && init.cache === "no-store") return probe(row.pid);
  throw new Error(url);
});
const media: HTMLAudioElement[] = [];
const play = vi.fn<(src: string, level: number) => Promise<void>>();
class AudioStub {
  src = "";
  currentTime = 0;
  volume = 1;
  paused = true;
  readyState = 0;
  duration = NaN;
  constructor() { media.push(this as unknown as HTMLAudioElement); }
  play() {
    expect(media.every(audio => audio.paused)).toBe(true);
    this.paused = false;
    return play(this.src, this.volume);
  }
  pause() { this.paused = true; }
  removeAttribute() { this.src = ""; }
  load() {}
}

beforeEach(async () => {
  localStorage.clear();
  media.length = 0;
  probe.mockReset();
  play.mockReset().mockResolvedValue(undefined);
  vi.stubGlobal("fetch", request);
  vi.stubGlobal("Audio", AudioStub);
  await i18n.changeLanguage("en");
  request.mockClear();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const audio = () => media.at(-1)!;
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}
const btn = (label: string) => Array.from(document.querySelectorAll("button")).find(b => b.textContent === label)!;
const click = (label: string) => act(async () => btn(label).click());
const start = () => click(i18n.t("renders.play"));
const row = (index: number) => document.querySelectorAll<HTMLButtonElement>("li > div:first-child > button:first-child")[index];
const select = (side: string) => document.querySelector<HTMLSelectElement>(`select[aria-label="Side ${side}"]`)!;
async function choose(side: string, index: number) {
  const field = select(side);
  field.value = JSON.stringify([renders[index].pid, file]);
  await act(async () => { field.dispatchEvent(new Event("change", { bubbles: true })); });
}
async function range(label: string, value: number) {
  const input = document.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
  expect(input.disabled).toBe(false);
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, String(value));
  await act(async () => { input.dispatchEvent(new Event("input", { bubbles: true })); });
}
async function fire(name: "playing" | "loadedmetadata" | "timeupdate" | "seeked" | "ended" | "error") {
  const current = audio();
  await act(async () => { current[`on${name}`]?.call(current, new Event(name)); });
}
async function metadata(duration: number) {
  Object.assign(audio(), { duration, readyState: 1 });
  await fire("loadedmetadata");
}
async function open() {
  const page = await mount(<RenderLibrary find="" onOpen={vi.fn()} />);
  await click("Compare finished files");
  await choose("A", 0);
  expect(select("B").textContent).not.toContain("alpha");
  await choose("B", 1);
  expect(play).not.toHaveBeenCalled();
  expect(request.mock.calls.map(([url]) => url)).toEqual([BASE + "/renders", path("alpha") + "?render_probe=1", path("beta") + "?render_probe=1"]);
  await click("Side A");
  return page;
}

it.each([[30, 50], [50, 30]])("tails %i/%i", async (a, b) => {
  localStorage.setItem("speech.render.previewVolume", "0");
  const bookmark = "speech.render.position." + revision("alpha");
  localStorage.setItem(bookmark, "9");
  await open();
  await metadata(a);
  await start();
  expect(play.mock.calls).toEqual([[pinned("alpha"), 0]]);
  await fire("playing");
  audio().currentTime = 12;
  const first = audio();
  await click("Side B");
  expect(first.paused).toBe(true);
  expect(audio().paused).toBe(true);
  await range(i18n.t("renderplay.seek"), 18);
  expect(audio().currentTime).toBe(0);
  await metadata(b);
  expect(audio().currentTime).toBe(18);
  await fire("seeked");
  expect(play.mock.calls[1]).toEqual([pinned("beta"), 0]);
  await fire("playing");
  await click("Pause");
  await range("Preview volume", 0.25);
  await click("Side A");
  await metadata(a);
  await fire("seeked");
  expect(audio().currentTime).toBe(18);
  expect(audio().volume).toBe(0.25);
  expect(audio().paused).toBe(true);
  if (a === 30) {
    await start();
    await fire("ended");
    await click("Side B");
    await metadata(b);
    await fire("seeked");
    expect(audio().currentTime).toBe(30);
  }
  await start();
  await fire("playing");
  audio().currentTime = 46;
  await fire("timeupdate");
  await click(a === 30 ? "Side A" : "Side B");
  await metadata(30);
  await fire("seeked");
  expect(audio().currentTime).toBe(30);
  expect(audio().paused).toBe(true);
  expect(localStorage.getItem(bookmark)).toBe("9");
});

it.each([0.1, 0.9])("blind %f", async random => {
  const { container } = await open();
  vi.spyOn(Math, "random").mockReturnValue(random);
  await click("Blind round");
  expect(container.innerHTML).not.toMatch(/alpha|beta|gamma|private|final|data-mcp-row/);
  expect(btn("Choose Side A and reveal").disabled).toBe(true);
  await start();
  await fire("playing");
  expect(audio().src).toBe(pinned(random < 0.5 ? "beta" : "alpha"));
  await click("Side B");
  await fire("playing");
  expect(container.innerHTML).not.toMatch(/alpha|beta|gamma|private|final|data-mcp-row/);
  await click("Choose Side B and reveal");
  expect(container.textContent).toContain("Your choice: Side B");
  expect(select("B").value).toContain(random < 0.5 ? "alpha" : "beta");
  await click("Blind round");
  await click("Reveal without choosing");
  expect(container.querySelector('[role="status"]')).toBeNull();
  const calls = play.mock.calls.length;
  await click("Return to file · Side A");
  expect(document.activeElement).toBe(row(0));
  expect(play).toHaveBeenCalledTimes(calls);
  expect(request.mock.calls.every(([, init]) => !init.method || ["HEAD", "GET"].includes(init.method))).toBe(true);
});

it("revision", async () => {
  localStorage.setItem("speech.render.previewVolume", "0");
  await open();
  await click("Blind round");
  await start();
  await fire("playing");
  const src = audio().src;
  probe.mockResolvedValueOnce(head("f".repeat(64)));
  await fire("error");
  expect(request.mock.calls.at(-2)?.[0]).toBe(src);
  expect(document.body.textContent).toContain("replaced");
  expect(btn("Choose Side A and reveal")).toBeUndefined();
  await click("Side B");
  await start();
  expect(play.mock.calls.at(-1)).toEqual([audio().src, 0]);
  probe.mockResolvedValueOnce(head("", 404));
  await fire("error");
  expect(document.querySelectorAll('[role="alert"]')).toHaveLength(2);
  expect(media.every(item => item.paused)).toBe(true);
});

it("pending", async () => {
  const page = await open();
  const pending = deferred<void>();
  play.mockReturnValueOnce(pending.promise);
  await start();
  const old = audio();
  const late = old.ontimeupdate!;
  await click("Pause");
  expect(old.paused).toBe(true);
  await choose("A", 2);
  await act(async () => {
    old.currentTime = 44;
    late.call(old, new Event("timeupdate"));
    pending.reject(new Error("late"));
  });
  expect(audio().src).toBe(pinned("gamma"));
  expect(audio().currentTime).toBe(0);
  expect(play).toHaveBeenCalledTimes(1);
  const waiting = deferred<Response>();
  probe.mockReturnValueOnce(waiting.promise);
  await start();
  const signal = request.mock.calls.at(-1)![1].signal;
  await page.unmount();
  expect(signal?.aborted).toBe(true);
  await act(async () => waiting.resolve(head(revision("gamma"))));
  expect(play).toHaveBeenCalledTimes(1);
});

it("escape", async () => {
  await mount(<RenderLibrary find="" onOpen={vi.fn()} />);
  await act(async () => row(1).click());
  const previous = audio();
  await click("Compare finished files");
  expect(previous.paused).toBe(true);
  await choose("A", 0);
  await choose("B", 1);
  const pending = deferred<void>();
  play.mockReturnValueOnce(pending.promise);
  await start();
  await choose("B", 2);
  await act(async () => pending.resolve());
  expect(audio().paused).toBe(true);
  await start();
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.activeElement).toBe(row(2));
  expect(media.every(item => item.paused)).toBe(true);
});

it("stale probe", async () => {
  const page = await open();
  await start();
  const waiting = deferred<Response>();
  probe.mockReturnValueOnce(waiting.promise);
  await click("Side B");
  const signal = request.mock.calls.at(-1)![1].signal;
  await choose("B", 2);
  expect(signal?.aborted).toBe(true);
  await act(async () => waiting.resolve(head("", 409)));
  expect(audio().src).toBe(pinned("gamma"));
  expect(document.querySelector('[role="alert"]')).toBeNull();
  expect(play).toHaveBeenCalledTimes(1);
  await start();
  await page.unmount();
  expect(audio().paused).toBe(true);
  expect(audio().src).toBe("");
});

it("single", async () => {
  await mount(<RenderLibrary find="alpha" onOpen={vi.fn()} />);
  const entry = document.querySelector<HTMLButtonElement>('button[aria-disabled="true"]')!;
  await act(async () => entry.click());
  expect(select("A")).toBeNull();
  expect(probe).not.toHaveBeenCalled();
});
