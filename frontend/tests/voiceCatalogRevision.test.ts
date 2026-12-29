import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, type VoiceCatalogSnapshot } from "../src/lib/api";

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [] }));
vi.mock("../src/lib/mcpBridge", () => ({ VOICES_CHANGED: "voices", useChanged: vi.fn() }));
vi.mock("../src/store", () => ({ useStore: () => vi.fn() }));
const translate = (key: string, args?: { error?: string }) => args?.error ? key + ":" + args.error : key;
let t = translate;
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t }) }));

type Props = { have: Set<string>; onClose: () => void; onGot: () => void };
const { default: Catalog } = await vi.importActual<{ default: ComponentType<Props> }>("../src/components/voices/VoiceCatalog.tsx");
const revision = "aBcD0123Ef".repeat(4);
const next = "F".repeat(40);
const voices = ["A", "B", "C"].map(name => ({ name, url: "https://example.invalid/" + name }));
const snapshot = { revision, voices };
const onGot = vi.fn();
let container: HTMLElement;
let root: Root;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  t = translate;
  onGot.mockClear();
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function render(have = new Set<string>()) {
  await act(async () => { root.render(createElement(Catalog, { have, onClose: vi.fn(), onGot })); });
}
const button = (key: string) => Array.from(container.querySelectorAll("button")).find(b => b.textContent === key)!;
const boxes = () => container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
const alertText = () => container.querySelector('[role="alert"]')?.textContent;
const click = async (element: HTMLElement) => { await act(async () => element.click()); };
const downloadAll = () => click(button("voices.downloadAllShown"));
const changed = { ok: false, error: "refresh_catalog" };

it("reads the snapshot and posts the exact revision or only name for legacy", async () => {
  const fetch = vi.fn().mockResolvedValueOnce(Response.json(snapshot))
    .mockResolvedValueOnce(Response.json({ ok: true })).mockResolvedValueOnce(Response.json({ ok: true }));
  vi.stubGlobal("fetch", fetch);
  expect(await api.voicesCatalog()).toEqual(snapshot);
  await api.voicesGet("A", revision);
  await api.voicesGet("B");
  expect(fetch.mock.calls[0][0]).toMatch(/\/voices\/catalog$/);
  expect(fetch.mock.calls.slice(1).map(([url, init]) => {
    expect(url).toMatch(/\/voices\/get$/);
    expect(init.method).toBe("POST");
    return JSON.parse(init.body);
  })).toEqual([{ name: "A", revision }, { name: "B" }]);
});

it.each(["", "a".repeat(39), "a".repeat(41), "z".repeat(40), " " + revision, revision + "\n", 12, null, undefined])(
  "rejects a present invalid revision %j before either action", async value => {
    vi.spyOn(api, "voicesCatalog").mockResolvedValue({ voices, revision: value } as VoiceCatalogSnapshot);
    const get = vi.spyOn(api, "voicesGet").mockResolvedValue({ ok: true });
    await render();
    expect(alertText()).toContain("voice.catalogFailed");
    for (const key of ["voices.downloadPicked", "voices.downloadAllShown"]) {
      expect(button(key).disabled).toBe(true);
      await click(button(key));
    }
    expect(get).not.toHaveBeenCalled();
  },
);

it("uses the pinned snapshot for both picks and skips owned names", async () => {
  vi.spyOn(api, "voicesCatalog").mockResolvedValue({ ...snapshot, fallback_reason: "revision_unavailable" });
  const get = vi.spyOn(api, "voicesGet").mockResolvedValue({ ok: true });
  await render(new Set(["B"]));
  expect(container.textContent).toContain("voices.catalogPinned");
  expect(container.textContent).not.toContain("https:");
  await click(boxes()[0]);
  await click(boxes()[1]);
  await click(button("voices.downloadPicked"));
  expect(get.mock.calls).toEqual([["A", revision], ["C", revision]]);
});

it("filters the batch and keeps its revision if another list arrives mid-request", async () => {
  vi.spyOn(api, "voicesCatalog").mockResolvedValueOnce({ revision, voices: voices.map(v => ({
    ...v, gender: v.name === "C" ? "male" : "female",
  })) }).mockResolvedValue({ voices, revision: next });
  let finish!: (result: { ok: boolean }) => void;
  const get = vi.spyOn(api, "voicesGet").mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValue({ ok: true });
  await render();
  await click(button("voices.gender_female"));
  await downloadAll();
  t = key => key;
  await render();
  await act(async () => finish({ ok: true }));
  expect(get.mock.calls).toEqual([["A", revision], ["B", revision]]);
});

it("downloads beyond the 400 rendered rows on a legacy server", async () => {
  const entries = Array.from({ length: 402 }, (_, i) => ({ name: String(i), url: "" }));
  vi.spyOn(api, "voicesCatalog").mockResolvedValue({ voices: entries });
  const get = vi.spyOn(api, "voicesGet").mockResolvedValue({ ok: true });
  await render(new Set(["0"]));
  expect(container.querySelectorAll("label")).toHaveLength(400);
  await downloadAll();
  expect(get).toHaveBeenCalledTimes(401);
  expect(get.mock.calls.every(([name, rev]) => name !== "0" && rev === undefined)).toBe(true);
});

it("stops at the second voice, retains success and requires a new decision", async () => {
  const list = vi.spyOn(api, "voicesCatalog").mockResolvedValueOnce(snapshot).mockResolvedValue({ voices, revision: next });
  const get = vi.spyOn(api, "voicesGet").mockResolvedValueOnce({ ok: true }).mockResolvedValueOnce(changed)
    .mockResolvedValue({ ok: true });
  await render();
  for (const box of boxes()) await click(box);
  await click(button("voices.downloadPicked"));
  expect(list).toHaveBeenCalledTimes(2);
  expect(get.mock.calls).toEqual([["A", revision], ["B", revision]]);
  expect(alertText()).toContain("voices.catalogChanged");
  expect(onGot).toHaveBeenCalledTimes(1);
  expect(boxes()).toHaveLength(2);
  expect(button("voices.downloadPicked").disabled).toBe(true);
  await downloadAll();
  expect(get.mock.calls.slice(2)).toEqual([["B", next], ["C", next]]);
});

it("keeps invalid_revision and refresh errors and ignores stale preview events", async () => {
  let rejectPlay!: (error: Error) => void;
  const audio = {
    pause: vi.fn(), onended: () => {},
    play: () => new Promise<void>((_, reject) => { rejectPlay = reject; }),
  };
  vi.stubGlobal("Audio", class { constructor() { return audio; } });
  let rejectList!: (error: Error) => void;
  vi.spyOn(api, "voicesCatalog").mockResolvedValueOnce(snapshot)
    .mockReturnValueOnce(new Promise((_, reject) => { rejectList = reject; }));
  const get = vi.spyOn(api, "voicesGet").mockResolvedValueOnce({ ok: false, error: "invalid_revision" })
    .mockResolvedValueOnce(changed);
  await render();
  await click(boxes()[0]);
  await click(container.querySelector<HTMLButtonElement>("label button")!);
  await downloadAll();
  expect(audio.pause).toHaveBeenCalledOnce();
  expect(button("voices.downloadPicked").disabled).toBe(true);
  await act(async () => rejectList(new Error("offline")));
  await act(async () => { audio.onended(); rejectPlay(new Error("stale")); });
  expect(alertText()).toContain("voices.catalogChanged");
  expect(alertText()).toContain("invalid_revision");
  expect(alertText()).toContain("voice.catalogFailed:offline");
  expect(alertText()).not.toContain("stale");
  expect(get).toHaveBeenCalledTimes(2);
  expect(button("voices.downloadAllShown").disabled).toBe(true);
});

it("ignores an older pending catalog and stops preview and pending work on unmount", async () => {
  const pause = vi.fn();
  vi.stubGlobal("Audio", class { pause = pause; play = async () => {}; });
  let late!: (value: VoiceCatalogSnapshot) => void;
  const list = vi.spyOn(api, "voicesCatalog").mockReturnValueOnce(new Promise(resolve => { late = resolve; }))
    .mockResolvedValue({ voices, revision: next });
  let finish!: (value: typeof changed) => void;
  const get = vi.spyOn(api, "voicesGet").mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await render();
  t = key => key;
  await render();
  await act(async () => late(snapshot));
  await click(container.querySelector<HTMLButtonElement>("label button")!);
  await downloadAll();
  await act(async () => root.render(null));
  expect(pause).toHaveBeenCalledOnce();
  await act(async () => finish(changed));
  expect(list).toHaveBeenCalledTimes(2);
  expect(get.mock.calls).toEqual([["A", next]]);
  expect(onGot).not.toHaveBeenCalled();
});
