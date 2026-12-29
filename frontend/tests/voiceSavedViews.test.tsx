import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { VoiceEntry } from "../src/lib/api";
import { applyVoiceFilter, NO_FILTER } from "../src/lib/voiceFilter";
import { VIEW_KEY } from "../src/lib/voiceSavedViews";
import { mount } from "./support/mounted";

vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
const { default: i18n } = await import("../src/lib/i18n");
const { default: VoiceLibrary } = await import("../src/components/voices/VoiceLibrary");
const { default: VoiceFilterBar } = await import("../src/components/voices/VoiceFilterBar");
const { VOICES_CHANGED } = await import("../src/lib/mcpBridge");
await i18n.changeLanguage("en");
const t = i18n.t.bind(i18n);
vi.unstubAllGlobals();

function voice(name: string, transcript: string | null = null, duration = 30): VoiceEntry {
  return {
    name, transcript, size: 123, audio: "private.wav", photo: null, original: false,
    card: {
      age: "adult", gender: "female", lang: "ru", tags: ["warm"], source: "file", duration_s: duration,
      consent: "", favorite: true, kind: "clone", transcript_auto: false, cleaned: false,
      variant_of: "", variant: "", license: "", rotate: false, lufs: -18,
    },
  };
}

let voices: VoiceEntry[];
const requests = vi.fn(async (url: string, init: RequestInit) => {
  const path = new URL(url, location.href).pathname;
  switch (path) {
    case "/voices": return Response.json({ voices, broken: [] });
    case "/engine/capabilities": return Response.json({ selection: {} });
    case "/voices/level": return Response.json({ lufs: -18 });
    case "/voices/transcript": {
      const { name, text } = JSON.parse(String(init.body));
      return Response.json({ voice: voice(name, text) });
    }
    case "/voices/export": return new Response("offline", { status: 503 });
    case "/voices/delete": return Response.json({ deleted: JSON.parse(String(init.body)).names });
    case "/journal": return Response.json({});
    default: throw Error(path);
  }
});
const payloads = (path: string) => requests.mock.calls.filter(([url]) => url.endsWith(path))
  .map(([, init]) => JSON.parse(String(init.body)));

beforeEach(() => {
  voices = [voice("Anna", "  "), voice("Beth", "secret"), voice("Cara", null, 29)];
  vi.stubGlobal("fetch", requests.mockClear());
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.removeItem(VIEW_KEY);
});

const open = () => mount(<VoiceLibrary onClose={vi.fn()} />);
const field = (label: string) => document.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label="${label}"]`)!;
const click = (label: string) => act(async () => {
  const button = [...document.querySelectorAll("button")].findLast(button => button.textContent === label);
  expect(button, label).toBeDefined();
  button!.click();
});
function fill(element: HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement, value: string) {
  act(() => {
    const prototype = Object.getPrototypeOf(element);
    Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(element, value);
    element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}
const rows = () => [...document.querySelectorAll("li[data-mcp-row] button[title].truncate")].map(button => button.textContent);
const reload = () => act(async () => { window.dispatchEvent(new CustomEvent(VOICES_CHANGED)); });
const storage = () => act(() => { window.dispatchEvent(new StorageEvent("storage", { key: VIEW_KEY })); });
const saved = () => JSON.parse(localStorage.getItem(VIEW_KEY)!);
const check = () => act(() => document.querySelector<HTMLInputElement>("li input[type=checkbox]")!.click());
const escape = () => act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });

async function create(name: string) {
  await click(t("voiceviews.create"));
  fill(field(t("voiceviews.name")), name);
  await click(t("voices.save"));
}

it("live rule", async () => {
  const first = await open();
  fill(field(t("voices.searchAll")), "warm");
  await click(t("voices.gender_female"));
  await click(t("voices.age_adult"));
  fill(field(t("voices.lang")), "ru");
  fill(field(t("voices.source")), "file");
  fill(field(t("voices.minDuration")), "30");
  fill(field(t("voices.sortBy")), "duration");
  fill(field(t("voices.transcript")), "without");
  await click(t("voices.favorites"));
  expect(rows()).toEqual(["Anna"]);
  check();
  await create("  Need   text  ");
  const rule = saved().views[0];
  expect(rule).toEqual({ id: expect.any(String), name: "Need text", filter: {
    q: "warm", gender: "female", age: "adult", source: "file", lang: "ru", minDur: 30,
    sort: "duration", transcript: "without", fav: true,
  } });
  expect(requests).toHaveBeenCalledTimes(2);
  await first.unmount();
  await open();
  fill(field(t("voiceviews.list")), rule.id);
  await click(t("voiceviews.apply"));
  expect(requests).toHaveBeenCalledTimes(4);
  expect(rows()).toEqual(["Anna"]);
  expect(document.querySelector("li input:checked")).toBeNull();
  voices.push(voice("Dora", null, 60));
  await reload();
  expect(rows()).toEqual(["Dora", "Anna"]);
  await click("Anna");
  fill(document.querySelector<HTMLTextAreaElement>("#ve-text")!, "private text");
  await click(t("voices.save"));
  expect(payloads("/voices/transcript")).toEqual([{ name: "Anna", text: "private text" }]);
  escape();
  expect(rows()).toEqual(["Dora"]);
  await reload();
  expect(rows()).toEqual(["Dora", "Anna"]);
  await click(t("voices.resetFilters"));
  expect(rows()).toHaveLength(4);
  await click(t("voiceviews.rename"));
  fill(field(t("voiceviews.name")), "Next");
  await click(t("voices.save"));
  expect(saved().views).toEqual([{ ...rule, name: "Next" }]);
  await click(t("voiceviews.remove"));
  expect(saved().views).toEqual([]);
  expect(rows()).toHaveLength(4);
  expect(payloads("/voices/delete")).toEqual([]);
});

it("visible targets", async () => {
  await open();
  check();
  fill(field(t("voices.transcript")), "with");
  check();
  await click(t("voices.deleteSelected", { n: 1 }));
  expect(document.querySelector('[role="alertdialog"]')).not.toBeNull();
  voices = [voice("Anna"), voice("Beth")];
  await reload();
  expect(document.querySelector('[role="alertdialog"]')).toBeNull();
  voices[1] = voice("Beth", "restored");
  await reload();
  await click(t("voices.resetFilters"));
  expect(document.querySelector("li input:checked")).toBeNull();
  fill(field(t("voices.transcript")), "with");
  check();
  await click(t("voices.exportPicked", { n: 1 }));
  expect(payloads("/voices/export")).toEqual([{ names: ["Beth"] }]);
  await click(t("voices.deleteSelected", { n: 1 }));
  await click(t("voices.deleteSelected", { n: 1 }));
  expect(payloads("/voices/delete")).toEqual([{ names: ["Beth"] }]);
});

it("storage sync", async () => {
  await open();
  const other = { id: crypto.randomUUID(), name: "Other", filter: { ...NO_FILTER, source: "lost" } };
  localStorage.setItem(VIEW_KEY, JSON.stringify({ version: 1, views: [other] }));
  storage();
  expect(rows()).toHaveLength(3);
  fill(field(t("voiceviews.list")), other.id);
  await click(t("voiceviews.apply"));
  expect(field(t("voices.source")).value).toBe("lost");
  expect(rows()).toEqual([]);
  localStorage.setItem(VIEW_KEY, JSON.stringify({ version: 1, views: [{ ...other, name: "Remote" }] }));
  await create(" remote ");
  expect(document.querySelector('[role="alert"]')?.textContent).toBe(t("voiceviews.duplicate"));
  escape();
  expect(field(t("voiceviews.name"))).toBeNull();
  await create("Mine");
  expect(saved().views.map((v: { name: string }) => v.name)).toEqual(["Remote", "Mine"]);
});

it("write denied", async () => {
  await open();
  await create("Original");
  const before = localStorage.getItem(VIEW_KEY);
  vi.stubGlobal("localStorage", {
    getItem: localStorage.getItem.bind(localStorage),
    setItem() { throw Error("quota"); },
  });
  await click(t("voiceviews.remove"));
  expect(document.querySelector('[role="alert"]')?.textContent).toBe(t("voiceviews.write"));
  expect(localStorage.getItem(VIEW_KEY)).toBe(before);
  expect(field(t("voiceviews.list")).textContent).toContain("Original");
});

it("read denied", async () => {
  await open();
  const setItem = vi.fn();
  vi.stubGlobal("localStorage", { getItem() { throw Error("permission"); }, setItem });
  await create("Blocked");
  expect(document.querySelector('[role="alert"]')?.textContent).toBe(t("voiceviews.read"));
  expect(setItem).not.toHaveBeenCalled();
});

it("late preview", async () => {
  const pause = vi.fn();
  let reject!: (reason: Error) => void;
  vi.stubGlobal("Audio", class {
    pause = pause;
    load = vi.fn();
    removeAttribute = vi.fn();
    play = () => new Promise<void>((_, fail) => { reject = fail; });
  });
  const ui = await open();
  const play = () => act(() => field(t("voice.preview") + ": Anna").click());
  play();
  voices.push(voice("Dora"));
  await reload();
  expect(pause).toHaveBeenCalledTimes(1);
  await act(async () => reject(Error("late")));
  expect(document.querySelector('[role="alert"]')).toBeNull();
  play();
  await ui.unmount();
  expect(pause).toHaveBeenCalledTimes(2);
});

it.each([
  ["invalid", "{"],
  ["invalid", JSON.stringify({ version: 1, views: [{ id: crypto.randomUUID(), name: "Bad", filter: { ...NO_FILTER, minDur: -1 } }] })],
  ["version", JSON.stringify({ version: 2, views: [] })],
] as const)("reject %s", async (error, raw) => {
  localStorage.setItem(VIEW_KEY, raw);
  await open();
  await create("New");
  expect(document.querySelector('[role="alert"]')?.textContent).toBe(t(`voiceviews.${error}`));
  expect(localStorage.getItem(VIEW_KEY)).toBe(raw);
  expect(rows()).toHaveLength(3);
});

it("catalog", async () => {
  await mount(<VoiceFilterBar filter={NO_FILTER} languages={[]} langLabel={String} onChange={vi.fn()} shown={1} total={1} t={t} />);
  expect(field(t("voices.transcript"))).toBeNull();
  expect(applyVoiceFilter(["test"], label => ({
    label, gender: "", age: "", lang: "", description: "", tags: [], source: "", favorite: false, duration: null, born: null,
  }), { ...NO_FILTER, transcript: "with" })).toEqual(["test"]);
});
