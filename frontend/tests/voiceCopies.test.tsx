import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { VoiceEntry } from "../src/lib/api";
import { VIEW_KEY } from "../src/lib/voiceSavedViews";
import { mount } from "./support/mounted";

vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
const { default: i18n } = await import("../src/lib/i18n");
const { default: VoiceLibrary } = await import("../src/components/voices/VoiceLibrary");
const { VOICES_CHANGED } = await import("../src/lib/mcpBridge");
const { BASE } = await import("../src/lib/api");
await i18n.changeLanguage("en");
const t = i18n.t.bind(i18n);
vi.unstubAllGlobals();

function voice(name: string): VoiceEntry {
  return {
    name, revision: "card", audio_revision: name.repeat(64), size: 42, transcript: "private",
    audio: "wav", original: false, photo: null,
    card: {
      display: "Same", tags: [], age: "", gender: "", lang: "", source: "file", consent: "",
      favorite: name !== "C", kind: "clone", transcript_auto: false, cleaned: false, lufs: -18,
      variant_of: "", variant: "", license: "", rotate: false,
    },
  };
}
let voices: VoiceEntry[];
const group = { names: ["A", "B"], different: ["source", "license", "consent", "variant", "transcript"] };
const complete = { groups: [group], checked: 3, skipped: [] };
const compare = vi.fn<() => Promise<Response>>();
const requests = vi.fn(async (url: string, init: RequestInit) => {
  const path = new URL(url, location.href).pathname;
  if (path === "/voices/exact-copies" && init.method === "POST") return compare();
  if (path === "/voices") return Response.json({ voices, broken: [] });
  if (path === "/engines") return Response.json({ engines: [] });
  if (path === "/engine/capabilities") return Response.json({ selection: {} });
  throw Error(path);
});
const pick = vi.fn();
const close = vi.fn();
const pause = vi.fn();
class Player {
  static urls: string[] = [];
  constructor(url: string) { Player.urls.push(url); }
  play = vi.fn().mockResolvedValue(undefined);
  pause = pause;
  removeAttribute = vi.fn();
  load = vi.fn();
}
beforeEach(() => {
  voices = ["A", "B", "C"].map(voice);
  vi.clearAllMocks();
  Player.urls = [];
  compare.mockImplementation(async () => Response.json(complete));
  vi.stubGlobal("fetch", requests);
  vi.stubGlobal("Audio", Player);
});
afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.removeItem(VIEW_KEY);
  expect(pick).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
  for (const [url, init] of requests.mock.calls) {
    expect(["/voices", "/engines", "/engine/capabilities", "/voices/exact-copies"]).toContain(new URL(url, location.href).pathname);
    if (!url.endsWith("/exact-copies")) expect(init.method ?? "GET").toBe("GET");
  }
});
const open = () => mount(<VoiceLibrary onClose={close} onPick={pick} />);
const panel = () => document.querySelector<HTMLElement>("section[aria-label]")!;
const button = (label: string) => [...document.querySelectorAll("button")].find(b => b.textContent === label)!;
const click = (label = t("voicecopies.title")) => act(async () => button(label).click());
const escape = () => act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
const member = () => panel().querySelector<HTMLElement>('[role="group"][aria-label="B"]');
const calls = () => requests.mock.calls.filter(([url]) => url.endsWith("/exact-copies")).map(([, init]) => init);
const refresh = () => act(async () => { window.dispatchEvent(new CustomEvent(VOICES_CHANGED)); });

it("saved filter", async () => {
  compare.mockResolvedValueOnce(Response.json({ ...complete, checked: 2 }));
  await open();
  await click(t("voices.favorites"));
  await click(t("voiceviews.create"));
  const field = document.querySelector<HTMLInputElement>(`[aria-label="${t("voiceviews.name")}"]`)!;
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, "Test");
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click(t("voices.save"));
  await click(t("voices.resetFilters"));
  await click(t("voiceviews.apply"));
  expect(compare).not.toHaveBeenCalled();
  expect(Player.urls).toEqual([]);
  const run = button(t("voicecopies.title"));
  await act(async () => { run.click(); run.click(); });
  expect(calls()).toHaveLength(1);
  expect(JSON.parse(String(calls()[0].body))).toEqual({ names: ["A", "B"], expected_audio: ["A".repeat(64), "B".repeat(64)] });
  expect(member()).toBeTruthy();
  expect(panel().textContent).toContain(t("voicecopies.license"));
  expect(panel().querySelector("input")).toBeNull();
});

it("editor and preview", async () => {
  await open();
  await click();
  const [play, edit] = member()!.querySelectorAll("button");
  act(() => play.click());
  expect(Player.urls).toEqual([`${BASE}/voices/sample?name=B&rev=${"B".repeat(64)}`]);
  await act(async () => { edit.focus(); edit.click(); });
  expect(pause).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(document.getElementById("ve-name"));
  expect((document.activeElement as HTMLInputElement).value).toBe("B");
  escape();
  expect(document.activeElement).toBe(edit);
  expect(compare).toHaveBeenCalledOnce();
  escape();
  expect(member()).toBeNull();
});

it("partial vs empty", async () => {
  compare.mockResolvedValueOnce(Response.json({ checked: 2, groups: [], skipped: [{ name: "C", reason: "unsupported" }] }));
  await open();
  await click();
  expect(panel().textContent).toContain(t("voicecopies.unsupported"));
  expect(panel().textContent).toContain(t("voicecopies.summary", { checked: "2", skipped: "1" }));
  expect(panel().textContent).not.toContain(t("voicecopies.none"));
  compare.mockResolvedValueOnce(Response.json({ ...complete, groups: [] }));
  await click(t("voicecopies.retry"));
  expect(panel().textContent).toContain(t("voicecopies.none"));
});

it("bad reports", async () => {
  await open();
  for (const patch of [
    { checked: 2 }, { groups: [group, group] }, { groups: [{ ...group, different: ["unknown"] }] },
    { checked: 2, skipped: [{ name: "A", reason: "unavailable" }] },
    ...[["A"], ["A", "D"], ["B", "A"]].map(names => ({ groups: [{ ...group, names }] })),
  ]) {
    compare.mockResolvedValueOnce(Response.json({ ...complete, ...patch }));
    await act(async () => panel().querySelector("button")!.click());
    expect(panel().textContent).toContain(t("voicecopies.invalid"));
    expect(member()).toBeNull();
  }
});

it("409", async () => {
  await open();
  await click();
  voices[1] = voice("D");
  compare.mockResolvedValueOnce(Response.json({ error: "voice_source_changed" }, { status: 409 }));
  await click(t("voicecopies.retry"));
  expect(document.body.textContent).toContain(t("voicecopies.changed"));
  expect(member()).toBeNull();
  expect(requests.mock.calls.filter(([url]) => url.endsWith("/voices"))).toHaveLength(2);
  compare.mockRejectedValueOnce(Error("offline"));
  await click();
  expect(panel().textContent).toContain(t("voicecopies.failed"));
  expect(JSON.parse(String(calls()[2].body)).names).toEqual(["A", "D", "C"]);
});

it("revision", async () => {
  await open();
  await click();
  act(() => member()!.querySelector("button")!.click());
  voices[1].audio_revision = "F".repeat(64);
  await refresh();
  expect(member()).toBeNull();
  expect(pause).toHaveBeenCalledOnce();
  await click();
  expect(JSON.parse(String(calls()[1].body)).expected_audio[1]).toBe("F".repeat(64));
  voices[1].audio_revision = undefined;
  await refresh();
  expect(button(t("voicecopies.title")).disabled).toBe(true);
  voices = voices.slice(0, 1);
  await refresh();
  expect(panel().textContent).toContain(t("voicecopies.few"));
  expect(compare).toHaveBeenCalledTimes(2);
});

it("metadata refresh", async () => {
  await open();
  let finish!: (response: Response) => void;
  compare.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await click();
  voices[0].card.license = "CC0";
  await refresh();
  expect(calls()[0].signal?.aborted).toBe(true);
  await click();
  await act(async () => finish(Response.json({ error: "voice_source_changed" }, { status: 409 })));
  expect(member()).toBeTruthy();
  expect(document.body.textContent).not.toContain(t("voicecopies.changed"));
});

it("ABA and unmount", async () => {
  const { unmount } = await open();
  let finish!: (response: Response) => void;
  compare.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await click();
  expect(panel().textContent).toContain(t("voicecopies.loading"));
  await click(t("voices.favorites"));
  await click(t("voices.favorites"));
  expect(calls()[0].signal?.aborted).toBe(true);
  await act(async () => finish(Response.json(complete)));
  expect(member()).toBeNull();
  let fail!: (error: Error) => void;
  compare.mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
  await click();
  await unmount();
  expect(calls()[1].signal?.aborted).toBe(true);
  await act(async () => fail(Error("late")));
  expect(compare).toHaveBeenCalledTimes(2);
});
