import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ListenEditor from "../src/components/listening/ListenEditor";
import { api, resetProjectRevisions } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { speechApi } from "../src/lib/speech";
import { mount } from "./support/mounted";

const source = {
  kind: "listening", name: "Interview", source: "mix.wav", created: 1, duration: 9, settings: {},
  speakers: { a: "Ada", b: "Ben" },
  lines: [1, 4, 7].map((start, i) => ({
    id: String(i), start, end: start + 1, text: "word", speaker: i ? "b" : "a", hidden: false,
    words: [{ text: "word", start, end: start + 1, cut: false }],
  })),
};
const route = {
  engine: "audio.cpp", family: "dialogue_sidon2", route_id: "split", model: "sidon", task: "ops", mode: "offline",
  selectable: true, running: true, usable: true, backend: "cpu", planned_backend: "cpu", release_id: "r", generation: "g",
  packages: [{ unitId: "u", variant: "cpu", installed: true, release_id: "r", generation: "g" }],
};
const preview_id = "a".repeat(32);
const files = ["z.wav", "a.wav"];
function pair(reverse = false) {
  return {
    start: 4, end: 5, rate: 24000, speakers: reverse ? ["b", "a"] : ["a", "b"],
    tracks: [0, 1].map(lane => ({ lane, frames: 24000, file: files[reverse ? 1 - lane : lane] })),
  };
}
function preview() {
  return { project_id: "original", preview_id, rev: 7, start: 4, end: 5, rate: 24000,
    expires_at_ms: Date.now() + 60000, tracks: [0, 1].map(index => ({ index, frames: 24000 })) };
}
let saved: unknown;
let available: boolean;
let refused: number;
const requests: { operation: string; order?: number[] }[] = [];
const reads: string[] = [];
const players: Player[] = [];
class Player extends EventTarget {
  currentTime = 0;
  play = async () => { players.push(this); };
  pause = vi.fn();
  removeAttribute = vi.fn();
}
const onOpen = vi.fn();
const editor = (pid: string) => createElement(ListenEditor, { pid, key: pid, onOpen, onBack: vi.fn() });
const button = (label: string) => {
  const found = Array.from(document.querySelectorAll("button")).find(node => node.textContent?.includes(label));
  expect(found, label + ": " + document.querySelector("dialog")?.textContent).toBeDefined();
  return found!;
};
async function click(label: string) {
  await act(async () => button(label).click());
}
async function choose(select: HTMLSelectElement, value: string) {
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
beforeEach(async () => {
  resetProjectRevisions();
  saved = undefined;
  available = true;
  refused = 0;
  requests.length = reads.length = players.length = 0;
  onOpen.mockReset();
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  vi.stubGlobal("Audio", Player);
  vi.stubGlobal("EventSource", class { constructor(url: string) { throw new Error(url); } });
  vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(async function (this: HTMLMediaElement) {
    this.dispatchEvent(new Event("play"));
  });
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(speechApi, "saveExportAs").mockResolvedValue({ path: null });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    reads.push(url);
    if (url.endsWith("/settings/ui-lang") || url.endsWith("/setup/catalogue")) return Response.json({});
    if (url.includes("/setup/status")) return Response.json({ engine_capabilities: { schema: 1, routes: available ? [route] : [] } });
    if (url.includes("/process/" + preview_id)) return new Response("audio");
    if (url.endsWith("/listen/original/process")) {
      const body = JSON.parse(String(init.body));
      requests.push(body);
      return refused ? new Response(null, { status: refused }) : Response.json({ job_id: body.operation });
    }
    if (/\/listen\/(original|copy|other)$/.test(url) && init.method !== "PUT") {
      return Response.json({ ...source, dialogue_pair: saved }, { headers: { "x-project-rev": "7" } });
    }
    if (url.endsWith("/listen/subtitle-rules")) return Response.json({ rules: [] });
    throw new Error(url);
  });
  vi.spyOn(api, "watchJob").mockImplementation(async id => {
    if (id === "separate_dialogue") return preview();
    const dialogue_pair = pair(requests.at(-1)?.order?.[0] === 1);
    saved = dialogue_pair;
    return { ...dialogue_pair, project_id: "copy", dialogue_pair };
  });
  await i18n.changeLanguage("en");
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function open(selected = true) {
  const view = await mount(editor("original"));
  if (selected) {
    const list = view.container.querySelector("ol")!;
    for (const key of ["ArrowLeft", "ArrowRight"]) {
      await act(async () => { list.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true })); });
    }
  }
  await act(async () => document.querySelector<HTMLButtonElement>(`button[aria-haspopup="menu"][aria-label="${i18n.t("nav.editorMore")}"]`)!.click());
  await click(i18n.t("listenProcess.title"));
  if (available) await choose(document.querySelector("dialog select")!, "split");
  return view;
}

it("requires a range and a confirmed local capability", async () => {
  const view = await open(false);
  expect(document.querySelector("dialog")?.textContent).not.toContain("Create preview");
  await view.unmount();
  available = false;
  await open();
  expect(document.querySelector("dialog")?.textContent).toContain(i18n.t("idea11.missing"));
  expect(document.querySelector("option[value=split]")).toBeNull();
  expect(requests).toEqual([]);
});

it.each([false, true])("publishes once and reopens with independent real WAV actions (reverse %s)", async reverse => {
  const view = await open();
  await click("Create preview");
  expect(requests).toEqual([{ operation: "separate_dialogue", model: "split", rev: 7, start: 4, end: 5 }]);
  await click("Original mix");
  expect(players[0].currentTime).toBe(4);
  players[0].currentTime = 4.25;
  await click("Track 1");
  expect(players[0].pause).toHaveBeenCalled();
  expect(players[1].currentTime).toBe(0.25);
  await click("Previous phrase");
  expect(players[2].currentTime).toBe(1);
  await click("Track 2");
  expect(players[3].currentTime).toBe(0.25);
  expect(reads.filter(url => url.includes(preview_id)).map(url => url.slice(-1))).toEqual(["0", "1"]);
  await choose(document.querySelector('select[aria-label="Track 1"]')!, "a");
  await choose(document.querySelector('select[aria-label="Track 2"]')!, "b");
  if (reverse) await click("Swap tracks");
  const keep = button("Save both tracks");
  await act(async () => { keep.click(); keep.click(); });
  expect(requests.slice(1)).toEqual([{ operation: "dialogue_keep", rev: 7, preview_id,
    speakers: pair(reverse).speakers, order: reverse ? [1, 0] : [0, 1] }]);
  expect(onOpen.mock.calls).toEqual([["copy"]]);
  await view.unmount();
  available = false;
  reads.length = 0;
  const reopened = await mount(editor("copy"));
  expect(speechApi.saveExportAs).not.toHaveBeenCalled();
  const audio = () => reopened.container.querySelector("audio")!;
  expect(audio().src).toMatch(/\/listen\/copy\/audio$/);
  const play = async () => act(async () => { await audio().play(); });
  audio().currentTime = 7;
  await click("Track 1");
  await play();
  expect(audio().src).toMatch(/audio\?lane=0$/);
  expect(audio().currentTime).toBe(0);
  audio().currentTime = 0.4;
  const first = audio();
  await click("Track 2");
  expect(vi.mocked(first.pause).mock.contexts).toContain(first);
  await play();
  expect(audio().src).toMatch(/audio\?lane=1$/);
  expect(audio().currentTime).toBeCloseTo(0.4);
  await click("Original mix");
  expect(audio().currentTime).toBeCloseTo(4.4);
  expect(audio().src).toMatch(/\/audio$/);
  expect(reads.some(url => url.includes(preview_id) || url.includes("/exports/"))).toBe(false);
  const save = vi.mocked(speechApi.saveExportAs);
  save.mockResolvedValueOnce({ path: "saved.wav" });
  await click("Save track 1 as WAV");
  expect(reopened.container.textContent).toContain("saved.wav");
  await click("Save track 2 as WAV");
  expect(save.mock.calls).toEqual(pair(reverse).tracks.map(track => ["copy", track.file]));
  expect(reopened.container.querySelectorAll(".lucide-check")).toHaveLength(1);
  expect(requests).toHaveLength(2);
  await click(i18n.t("listen.export"));
  expect(document.querySelectorAll('[role="radio"]')).toHaveLength(5);
});

it("reports errors and isolates pending saves and playback across projects", async () => {
  saved = pair();
  const view = await mount(editor("copy"));
  const save = vi.mocked(speechApi.saveExportAs);
  save.mockRejectedValueOnce(new Error("disk full"));
  await click("Save track 1 as WAV");
  expect(view.container.textContent).toContain("disk full");
  let finish!: (value: { path: string }) => void;
  save.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const second = button("Save track 2 as WAV");
  await act(async () => { second.click(); second.click(); });
  expect(save).toHaveBeenCalledTimes(2);
  await click("Track 2");
  const old = view.container.querySelector("audio")!;
  await act(async () => old.play());
  await view.rerender(editor("other"));
  expect(vi.mocked(old.pause).mock.contexts).toContain(old);
  await act(async () => finish({ path: "late.wav" }));
  expect(view.container.textContent).not.toContain("late.wav");
  expect(view.container.textContent).not.toContain("disk full");
  expect(requests).toEqual([]);
});

it.each([undefined, null, { tracks: [pair().tracks[0]] }, ...["z.wav", "../x.wav", "C:x.wav", "nul.wav"].map(file => {
  const invalid = pair();
  invalid.tracks[1].file = file;
  return invalid;
})])("never offers WAV actions for missing or malformed pairs %j", async value => {
  saved = value;
  const view = await mount(editor("copy"));
  expect(view.container.querySelector("audio")).not.toBeNull();
  expect(view.container.textContent).not.toContain("Save track");
  expect(speechApi.saveExportAs).not.toHaveBeenCalled();
});

it.each([409, 410])("rejects keep without retry (%i)", async status => {
  await open();
  await click("Create preview");
  refused = status;
  await click("Save both tracks");
  expect(document.querySelector("dialog [role=alert]")).not.toBeNull();
  expect(requests.map(r => r.operation)).toEqual(["separate_dialogue", "dialogue_keep"]);
  expect(onOpen).not.toHaveBeenCalled();
});

it("does not replace an unreadable lane with the mix", async () => {
  saved = pair();
  const view = await mount(editor("copy"));
  await click("Track 2");
  const audio = view.container.querySelector("audio")!;
  await act(async () => { audio.dispatchEvent(new Event("error")); });
  expect(view.container.textContent).toContain(i18n.t("listenProcess.audioError"));
  expect(view.container.querySelector("audio")!.src).toMatch(/audio\?lane=1$/);
  expect(speechApi.saveExportAs).not.toHaveBeenCalled();
});

it("refuses expired leases before submitting keep", async () => {
  await open();
  await click("Create preview");
  vi.spyOn(Date, "now").mockReturnValue(Date.now() + 70000);
  await click("Save both tracks");
  expect(document.querySelector("dialog")?.textContent).toContain(i18n.t("listenProcess.expired"));
  expect(requests).toHaveLength(1);
});

it("rejects a keep result for the original rather than a copy", async () => {
  await open();
  await click("Create preview");
  const dialogue_pair = { ...pair(), speakers: [null, null] };
  vi.mocked(api.watchJob).mockResolvedValueOnce({ ...dialogue_pair, dialogue_pair, project_id: "original" });
  await click("Save both tracks");
  expect(document.querySelector("dialog [role=alert]")).not.toBeNull();
  expect(onOpen).not.toHaveBeenCalled();
  expect(document.body.textContent).not.toContain("Save track");
});

it("discards a swapped preview on close", async () => {
  await open();
  await click("Create preview");
  await click("Swap tracks");
  await click("Track 1");
  expect(reads.at(-1)).toContain(preview_id + "/1");
  await act(async () => { document.querySelector("dialog")!.dispatchEvent(new Event("cancel")); });
  expect(players[0].pause).toHaveBeenCalled();
  expect(requests).toHaveLength(1);
  expect(onOpen).not.toHaveBeenCalled();
});

it("rejects a foreign preview and ignores a late job after disposal", async () => {
  const view = await open();
  vi.mocked(api.watchJob).mockResolvedValueOnce({ ...preview(), project_id: "other" });
  await click("Create preview");
  expect(button("Save both tracks").disabled).toBe(true);
  let finish!: (value: unknown) => void;
  vi.mocked(api.watchJob).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  vi.spyOn(api, "cancelJob").mockResolvedValue({ id: "separate_dialogue", status: "cancelled" });
  await click("Create preview");
  await view.rerender(editor("other"));
  await act(async () => finish(preview()));
  expect(view.container.textContent).not.toContain("Save track");
  expect(onOpen).not.toHaveBeenCalled();
});
