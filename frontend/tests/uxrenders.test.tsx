import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
vi.hoisted(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response()));
});
import RenderLibrary from "../src/components/speech/RenderLibrary";
import i18n from "../src/lib/i18n";
import { BASE } from "../src/lib/api";

const renders = ["first", "second"].map(pid => ({
  pid, project: "Book " + pid, file: "chapter".repeat(24) + ".wav",
  bytes: 2048, mtime: 100, recipe: null,
}));
const media: HTMLAudioElement[] = [];
const play = vi.fn<() => Promise<void>>();
const onOpen = vi.fn();
const request = vi.fn(async (url: string, init: RequestInit) => {
  if (url.endsWith("/settings/ui-lang")) return new Response();
  if (url === BASE + "/renders") return Response.json({ renders });
  if (init.method === "HEAD") return new Response(null, {
    headers: { "X-Speech-Render-Revision": "a".repeat(64) },
  });
  if (url.endsWith("/save-as")) return Response.json({ path: "copy.wav" });
  throw new Error(url);
});

beforeEach(async () => {
  localStorage.clear();
  media.length = 0;
  play.mockReset().mockResolvedValue(undefined);
  onOpen.mockClear();
  vi.stubGlobal("Audio", class {
    src = "";
    currentTime = 0;
    readyState = 0;
    play = play;
    pause = vi.fn();
    load = vi.fn();
    removeAttribute(name: string) { if (name === "src") this.src = ""; }
    constructor() { media.push(this as unknown as HTMLAudioElement); }
  });
  vi.stubGlobal("fetch", request);
  await i18n.changeLanguage("en");
  request.mockClear();
});
afterEach(() => { vi.unstubAllGlobals(); });

const ui = (find = "") => <RenderLibrary find={find} onOpen={onOpen} />;
const row = (index: number) => document.querySelectorAll("li")[index];
const button = (index: number, text: string) =>
  Array.from(row(index).querySelectorAll("button")).find(item => item.textContent === text)!;
const click = (item: HTMLButtonElement) => act(async () => item.click());

it("distinguishes an empty library from a search miss", async () => {
  request.mockResolvedValueOnce(Response.json({ renders: [] }));
  const page = await mount(ui());
  expect(page.container.textContent).toContain(i18n.t("renders.none"));
  await page.unmount();
  const filtered = await mount(ui("absent"));
  expect(filtered.container.textContent).toContain(i18n.t("renders.noneFound"));
  await filtered.rerender(ui("   "));
  expect(filtered.container.querySelectorAll("li")).toHaveLength(2);
  expect(media).toHaveLength(0);
  expect(request).toHaveBeenCalledTimes(2);
});

it("offers manual play after autoplay denial and keeps the selected project and position on save", async () => {
  await mount(ui("second"));
  play.mockRejectedValueOnce(new DOMException("blocked", "NotAllowedError"));
  await click(button(0, "Listen"));
  expect(row(0).querySelector('[role="alert"]')?.textContent).toBe(i18n.t("renderplay.blocked"));
  expect(play).toHaveBeenCalledTimes(1);
  await click(button(0, "Play manually"));
  expect(play).toHaveBeenCalledTimes(2);
  expect(row(0).querySelector('[role="alert"]')).toBeNull();
  const audio = media.at(-1)!;
  await act(async () => {
    audio.onplaying!(new Event("playing"));
    audio.currentTime = 85;
    audio.ontimeupdate!(new Event("timeupdate"));
  });
  await click(button(0, "Save as…"));
  expect(request.mock.calls.at(-1)?.[0]).toBe(BASE + "/projects/second/exports/" + renders[1].file + "/save-as");
  expect(row(0).textContent).toContain("copy.wav");
  expect(row(0).textContent).toContain("1:25");
  expect(onOpen).not.toHaveBeenCalled();
  await click(button(0, "Open the project"));
  expect(onOpen).toHaveBeenCalledWith("second");
  expect(document.querySelectorAll("li")).toHaveLength(1);
});

it("keeps metadata local to the file, ignores late events and releases both players", async () => {
  const page = await mount(ui());
  expect(row(0).textContent).toContain(renders[0].file);
  expect(row(0).textContent).toContain(i18n.t("renderplay.unknown"));
  await click(button(0, "Listen"));
  const first = media[0];
  const metadata = first.onloadedmetadata!;
  Object.assign(first, { duration: 183, readyState: 1 });
  await act(async () => { metadata.call(first, new Event("loadedmetadata")); });
  await click(button(1, "Listen"));
  expect(first.src).toBe("");
  Object.assign(first, { duration: 600 });
  await act(async () => { metadata.call(first, new Event("loadedmetadata")); });
  expect(row(0).textContent).toContain("3:03");
  expect(row(1).textContent).not.toContain("10:00");
  expect(button(1, "Pause")).toBeTruthy();
  await page.unmount();
  expect(media[1].pause).toHaveBeenCalled();
  expect(media[1].src).toBe("");
});

it("reports a missing path separately from autoplay denial", async () => {
  await mount(ui());
  request.mockResolvedValueOnce(new Response(null, { status: 404 }));
  await click(button(0, "Listen"));
  expect(row(0).querySelector('[role="alert"]')?.textContent).toBe(i18n.t("renderplay.missing"));
  expect(button(0, "Play manually")).toBeUndefined();
  expect(play).not.toHaveBeenCalled();
});
