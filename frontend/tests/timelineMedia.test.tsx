import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as editorView from "../src/components/speech/EditorView";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import ProjectTimeline from "../src/components/speech/ProjectTimeline";
import { api } from "../src/lib/api";
import { FLAT_MIX, speechApi, type TimelineBlock, type Track } from "../src/lib/speech";
import { block, project, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("EventSource", class { close() {} });
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  vi.stubGlobal("Audio", class { constructor() { throw new Error("Unexpected audio"); } });
});
vi.mock("../src/lib/speech", async (original) => {
  const speech = await original<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});
vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/engines", async (original) => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: () => [],
}));
vi.mock("../src/lib/voices", async (original) => ({
  ...await original<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
vi.mock("../src/components/speech/BlockRow", () => ({ default: () => null }));
vi.mock("../src/components/speech/Transport", () => ({ default: () => null }));

const file = "part 1.wav";
const voice: TimelineBlock = {
  block: "b", speaker: "Ann", start: 0, end: 2, voiced: true, overlap: null, cut_previous: false,
  prev: null, take: file, take_secs: 2, cut: null, mix: FLAT_MIX,
};
function track(cut: [number, number] | null = null): Track {
  return { id: "track", name: "Room", gain_db: 0, muted: false,
    clips: [{ id: "clip", file, label: "Room", start: 0, duration: 2, cut }] };
}
function book(created: number, tracks: Track[]) {
  return project([block("b", "one", [take(1, { file, created })], { speaker: "Ann" })], { tracks });
}
function timeline(refresh: unknown, tracks: Track[], pid = "p") {
  return <ProjectTimeline pid={pid} refresh={refresh} tracks={tracks} speakers={["Ann"]} cueTimed={false}
    tintOf={() => "blue"} textOf={() => "one"} onChoose={vi.fn()} onJump={vi.fn()} onMontage={vi.fn()}
    onPlay={vi.fn()} onTrackClip={vi.fn()} onTrack={vi.fn()} onAddFiles={vi.fn()} onMusic={vi.fn()}
    onPlayMedia={vi.fn()} onClose={vi.fn()} />;
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}
type Wave = Awaited<ReturnType<typeof speechApi.mediaPeaks>>;
const wave = (height: number): Wave => ({ secs: 2, per_second: 1, peaks: [height, height / 2] });
function heights(container: HTMLElement) {
  return Array.from(container.querySelectorAll('[role="group"]'), group =>
    Array.from(group.querySelectorAll("svg rect"), rect => Number(rect.getAttribute("height"))));
}
const click = (button: HTMLButtonElement) => act(async () => { button.click(); });
const montage = (container: HTMLElement) => click(Array.from(container.querySelectorAll("button"))
  .find(button => button.textContent === "timeline.montage")!);

beforeEach(() => {
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  vi.stubGlobal("EventSource", class { close() {} });
  vi.spyOn(speechApi, "timeline").mockResolvedValue({ blocks: [] });
  vi.spyOn(speechApi, "mediaPeaks").mockResolvedValue(wave(0.25));
  vi.spyOn(speechApi, "takePeaks").mockResolvedValue(wave(0.5));
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("keeps identical take and media names separate and retries only the failed source", async () => {
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [voice] });
  vi.mocked(speechApi.takePeaks).mockRejectedValueOnce(new Error("bad take"));
  const room = track();
  room.clips.push({ ...room.clips[0], id: "repeat", start: 2 });
  const { container } = await mount(timeline(1, [room]));
  await montage(container);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("bad take");
  expect(heights(container)).toEqual([[], [0.5, 0.25], [0.5, 0.25]]);
  await montage(container);
  await montage(container);
  expect(heights(container)).toEqual([[1, 0.5], [0.5, 0.25], [0.5, 0.25]]);
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(speechApi.takePeaks).toHaveBeenCalledTimes(2);
  expect(speechApi.takePeaks).toHaveBeenCalledWith("p", file);
  expect(speechApi.mediaPeaks).toHaveBeenCalledExactlyOnceWith("p", file);
});

it("never requests the previous project's rows under the new pid or reads its late response", async () => {
  const old = deferred<Wave>();
  const next = deferred<{ blocks: TimelineBlock[] }>();
  vi.mocked(speechApi.timeline).mockResolvedValueOnce({ blocks: [voice] }).mockReturnValueOnce(next.promise);
  vi.mocked(speechApi.takePeaks).mockReturnValueOnce(old.promise);
  const { container, rerender } = await mount(timeline(1, []));
  await montage(container);
  await rerender(timeline(1, [], "other"));
  expect(heights(container)).toEqual([]);
  expect(speechApi.takePeaks).toHaveBeenCalledOnce();
  await act(async () => next.resolve({ blocks: [voice] }));
  expect(heights(container)).toEqual([[1, 0.5]]);
  const obsolete = wave(0.875);
  const read = vi.fn(() => [0.875]);
  Object.defineProperty(obsolete, "peaks", { get: read });
  await act(async () => old.resolve(obsolete));
  expect(read).not.toHaveBeenCalled();
  expect(heights(container)).toEqual([[1, 0.5]]);
  expect(vi.mocked(speechApi.takePeaks).mock.calls).toEqual([["p", file], ["other", file]]);
});

it("uses the saved take identity, not its number, duration or visual cut", async () => {
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [voice] });
  const old = deferred<Wave>();
  vi.mocked(speechApi.takePeaks).mockReturnValueOnce(old.promise);
  const { container, rerender } = await mount(timeline(book(1, []), []));
  await montage(container);
  await rerender(timeline(undefined, []));
  await rerender(timeline(book(2, []), []));
  expect(heights(container)).toEqual([[1, 0.5]]);
  await act(async () => old.reject(new Error("late take")));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  const trimmed = book(2, []);
  trimmed.chapters[0].blocks[0].takes[0].cut = [1, 2];
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [{ ...voice, cut: [1, 2] }] });
  await rerender(timeline(trimmed, []));
  expect(heights(container)).toEqual([[0.5]]);
  expect(speechApi.takePeaks).toHaveBeenCalledTimes(2);
});

function wav(sample: number) {
  const bytes = new Uint8Array(44 + 16000);
  const header = new DataView(bytes.buffer);
  const label = (offset: number, text: string) => bytes.set(new TextEncoder().encode(text), offset);
  label(0, "RIFF");
  header.setUint32(4, bytes.length - 8, true);
  label(8, "WAVEfmt ");
  header.setUint32(16, 16, true);
  header.setUint16(20, 1, true);
  header.setUint16(22, 1, true);
  header.setUint32(24, 8000, true);
  header.setUint32(28, 8000, true);
  header.setUint16(32, 1, true);
  header.setUint16(34, 8, true);
  label(36, "data");
  header.setUint32(40, 16000, true);
  bytes.fill(sample, 44);
  return bytes;
}

it("invalidates an unversioned path on replacement and rollback, but not on save or trim", async () => {
  const first = wav(160);
  const second = wav(224);
  expect(first.length).toBe(second.length);
  const peaks = (bytes: Uint8Array) => wave((bytes[44] - 128) / 128);
  const pending = deferred<Wave>();
  vi.mocked(speechApi.mediaPeaks).mockResolvedValueOnce(peaks(first)).mockReturnValueOnce(pending.promise)
    .mockResolvedValueOnce(peaks(first)).mockRejectedValueOnce(new Error("missing media"));
  const initial = book(1, [track()]);
  const { container, rerender } = await mount(timeline(initial, initial.tracks!));
  await montage(container);
  expect(heights(container)).toEqual([[0.5, 0.25]]);
  const trimmed = book(1, [track([1, 2])]);
  await rerender(timeline(undefined, trimmed.tracks!));
  expect(heights(container)).toEqual([[0.25]]);
  await rerender(timeline(trimmed, trimmed.tracks!));
  await rerender(timeline(trimmed, [track([1, 2])]));
  expect(speechApi.mediaPeaks).toHaveBeenCalledOnce();
  const replaced = structuredClone(trimmed);
  await rerender(timeline(replaced, replaced.tracks!));
  expect(heights(container)).toEqual([[]]);
  await rerender(timeline(trimmed, trimmed.tracks!));
  await act(async () => pending.resolve(peaks(second)));
  expect(heights(container)).toEqual([[0.25]]);
  await rerender(timeline(replaced, replaced.tracks!));
  expect(heights(container)).toEqual([[]]);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("missing media");
  expect(speechApi.mediaPeaks).toHaveBeenCalledTimes(4);
});

it("keeps one pending media request through a trim, and ignores a late error after a pid change", async () => {
  const old = deferred<Wave>();
  vi.mocked(speechApi.mediaPeaks).mockReturnValueOnce(old.promise);
  const { container, rerender } = await mount(timeline(1, [track()]));
  await montage(container);
  await rerender(timeline(undefined, [track([1, 2])]));
  await rerender(timeline(2, [track([1, 2])]));
  expect(speechApi.mediaPeaks).toHaveBeenCalledOnce();
  await rerender(timeline(2, [track()], "other"));
  await act(async () => old.reject(new Error("previous project")));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(heights(container)).toEqual([[0.5, 0.25]]);
  expect(vi.mocked(speechApi.mediaPeaks).mock.calls).toEqual([["p", file], ["other", file]]);
});

it("releases pending work when montage is disabled or unmounted", async () => {
  const old = deferred<Wave>();
  const next = deferred<Wave>();
  vi.mocked(speechApi.takePeaks).mockReturnValueOnce(old.promise).mockReturnValueOnce(next.promise);
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [voice] });
  const { container, unmount } = await mount(timeline(1, [track()]));
  await montage(container);
  await montage(container);
  await montage(container);
  expect(speechApi.takePeaks).toHaveBeenCalledTimes(2);
  await act(async () => old.resolve(wave(0.875)));
  expect(heights(container)).toEqual([[], []]);
  expect(container.querySelector('[role="alert"]')).toBeNull();
  await unmount();
  await act(async () => next.resolve(wave(0.5)));
  expect(speechApi.mediaPeaks).not.toHaveBeenCalled();
});

it("routes a timeline listen through the editor session and ignores the old clip after switching to a take", async () => {
  const pending = deferred<void>();
  const sounds: Sound[] = [];
  class Sound extends EventTarget {
    paused = true;
    currentTime = 0;
    readyState = 0;
    duration = 2;
    readonly src: string;
    constructor(src: string) { super(); this.src = src; sounds.push(this); }
    play() {
      expect(sounds.every(sound => sound.paused)).toBe(true);
      this.paused = false;
      return sounds.length === 1 ? pending.promise : Promise.resolve();
    }
    pause() { this.paused = true; }
  }
  vi.stubGlobal("Audio", Sound);
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  const studio = createFakeStudio({ p: book(1, [track([0.4, 1.2])]) });
  vi.mocked(speechApi.get).mockImplementation(studio.speechApi.get);
  vi.mocked(speechApi.put).mockImplementation(studio.speechApi.put);
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [voice] });
  const render = editorView.renderEditor;
  const calls: [string, [number, number]][] = [];
  vi.spyOn(editorView, "renderEditor").mockImplementation(model => {
    const play = model.playMedia;
    return render({ ...model, playMedia: (...args) => { calls.push(args); play(...args); } });
  });
  const { container, unmount } = await mount(<ProjectEditor pid="p" onBack={vi.fn()} />);
  await click(container.querySelector<HTMLButtonElement>('button[aria-label="timeline.hint"]')!);
  await montage(container);
  const [takeButton, clipButton] = container.querySelectorAll<HTMLButtonElement>('button[aria-label="timeline.listen"]');
  await click(clipButton);
  expect(calls).toEqual([[file, [0.4, 1.2]]]);
  expect(sounds).toHaveLength(1);
  sounds[0].readyState = 1;
  sounds[0].dispatchEvent(new Event("loadedmetadata"));
  expect(sounds[0]).toMatchObject({ src: speechApi.mediaUrl("p", file), currentTime: 0.4, paused: false });
  await click(takeButton);
  expect(sounds[1].src).toContain("/projects/p/takes/part%201.wav");
  await act(async () => {
    pending.reject(new Error("obsolete play"));
    sounds[0].dispatchEvent(new Event("error"));
  });
  expect(container.textContent).not.toContain("obsolete play");
  expect(container.querySelector('[role="alert"]')).toBeNull();
  await click(container.querySelector<HTMLButtonElement>('section[aria-label="timeline.title"] button[aria-label="a11y.close"]')!);
  expect(sounds.map(sound => sound.paused)).toEqual([true, false]);
  await act(async () => { sounds[1].dispatchEvent(new Event("error")); });
  expect(container.textContent).toContain("MediaError");
  expect(sounds[1].paused).toBe(true);
  await unmount();
});
