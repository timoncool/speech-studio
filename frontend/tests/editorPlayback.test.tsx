// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api, ApiError } from "../src/lib/api";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import { CONTINUOUS_KEY, currentPlaybackTake } from "../src/lib/continuousPlayback";
import type { EditorPlayer } from "../src/lib/editorBridge";
import { followJob } from "../src/lib/followJob";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import type {} from "../src/locales/additions/fk003";
import { block, project, settings, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("../src/lib/speech", async (original) => {
  const speech = await original<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: vi.fn() }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
const { publish } = vi.hoisted(() => ({
  publish: vi.fn<(editor: { player: EditorPlayer }) => void>(),
}));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: publish }));
vi.mock("../src/lib/engines", async (original) => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: () => [],
}));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/lib/voices", async (original) => ({
  ...await original<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));

const created: FakeAudio[] = [];
const played: FakeAudio[] = [];
let metadataReady: boolean;
let playResult: Promise<void>;
class FakeAudio extends EventTarget {
  currentTime = 0;
  duration = 2;
  readyState = metadataReady ? HTMLMediaElement.HAVE_METADATA : HTMLMediaElement.HAVE_NOTHING;
  volume = 1;
  playbackRate = 1;
  paused = true;
  onended: (() => void) | null = null;
  readonly src: string;
  constructor(src: string) {
    super();
    this.src = src;
    created.push(this);
  }
  play() {
    this.paused = false;
    played.push(this);
    const result = playResult;
    playResult = Promise.resolve();
    return result;
  }
  pause() { this.paused = true; }
  end() {
    this.pause();
    this.onended?.();
  }
}

function deferPlay() {
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  playResult = new Promise<void>((done, fail) => { resolve = done; reject = fail; });
  return { resolve, reject };
}

const pair = () => project([block("a", "one", [take(1)]), block("b", "two", [take(2)])], {
  status: { a: { state: "ready", key: "k1" }, b: { state: "ready", key: "k2" } },
});
function sixBlocks() {
  const blocks = ["a", "b", "c", "d", "e", "f"].map((id, i) =>
    block(id, id, [take(i + 1, { duration: 4 + i / 2 })], { speaker: i === 2 || i === 3 ? "Ben" : "Anna" }));
  return project(blocks, {
    status: Object.fromEntries(blocks.map((b) => [b.id, { state: "ready" as const, key: b.takes[0].key }])),
  });
}
const player = () => publish.mock.lastCall![0].player;
const order = () => played.map((a) => a.src);
const sources = () => created.map((a) => a.src);
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const seek = (position: string) => act(async () => {
  const slider = document.querySelector<HTMLInputElement>('[aria-label="transport.position"]')!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, position);
  slider.dispatchEvent(new Event("input", { bubbles: true }));
});

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("Audio", FakeAudio);
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "job" });
  vi.spyOn(speechApi, "queue").mockResolvedValue({ queue: [] });
  vi.spyOn(speechApi, "takeUrl").mockImplementation((_pid, file) => file);
  metadataReady = true;
  playResult = Promise.resolve();
  created.length = 0;
  played.length = 0;
  localStorage.removeItem(CONTINUOUS_KEY);
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function editor(book: SpeechProject, continuous = false) {
  if (continuous) localStorage.setItem(CONTINUOUS_KEY, "1");
  const studio = createFakeStudio({ book });
  vi.mocked(speechApi.get).mockImplementation(studio.speechApi.get);
  vi.mocked(speechApi.put).mockImplementation(studio.speechApi.put);
  const { container, unmount } = await mount(<ProjectEditor pid="book" onBack={vi.fn()} />);
  const click = async (label: string, id?: string) => {
    const scope = id ? container.querySelector(`#block-${id}`)! : container;
    const button = Array.from(scope.querySelectorAll("button")).find((b) =>
      b.getAttribute("aria-label") === label || b.textContent === label);
    expect(button, label).toBeTruthy();
    expect(button!.disabled).toBe(false);
    await act(async () => button!.click());
  };
  return Object.assign(click, { unmount });
}

it("opens the missing Mat-TTS card for a single block overriding the project engine", async () => {
  const book = pair();
  book.chapters[0].blocks[0].engine = "mat-tts-v3";
  const click = await editor(book);
  vi.mocked(speechApi.synth).mockRejectedValueOnce(new ApiError("model_missing", "missing"));
  const targets: string[] = [];
  const capture = (e: Event) => targets.push((e as CustomEvent<string>).detail);
  window.addEventListener(OPEN_SETTINGS_EVENT, capture);
  try {
    await click("speech.newTake", "a");
    expect(targets).toEqual(["models:mat-tts-v3"]);
  } finally {
    window.removeEventListener(OPEN_SETTINGS_EVENT, capture);
  }
});

it("creates only A while A plays", async () => {
  const click = await editor(pair(), true);
  await click("transport.fromStart");
  expect(order()).toEqual(["take-1.flac?n=1"]);
  expect(sources()).toEqual(["take-1.flac?n=1"]);
});

it("times six takes", async () => {
  const book = sixBlocks();
  const click = await editor(book, true);
  await click("transport.fromStart");
  const expected: string[] = [];
  const gaps = [300, 600, 300, 600, 300];
  for (const [i, b] of book.chapters[0].blocks.entries()) {
    expected.push(`take-${i + 1}.flac?n=${i + 1}`);
    expect(sources()).toEqual(expected);
    expect(order()).toEqual(expected);
    const current = created[i];
    expect(created.filter((a) => !a.paused)).toEqual([current]);
    expect(player().state().playing).toBe(b.id);
    current.duration = b.takes[0].duration;
    await advance(current.duration * 1000);
    expect(current.paused).toBe(false);
    current.currentTime = current.duration;
    await act(async () => current.end());
    expect(current.onended).toBeNull();
    if (i < gaps.length) {
      await advance(gaps[i] - 1);
      expect(sources()).toEqual(expected);
      expect(order()).toEqual(expected);
      expect(created.every((a) => a.paused)).toBe(true);
      await advance(1);
    }
  }
  await advance(1000);
  expect(sources()).toEqual(expected);
  expect(order()).toEqual(expected);
  expect(player().state()).toMatchObject({ playing: null, queued: [] });
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("holds and cancels gaps", async () => {
  const click = await editor(sixBlocks(), true);
  await click("transport.fromStart");
  await act(async () => created[0].end());
  await advance(100);
  await click("transport.pause");
  await advance(1000);
  await click("transport.resume");
  await advance(199);
  expect(sources()).toEqual(["take-1.flac?n=1"]);
  await advance(1);
  expect(order()).toEqual(["take-1.flac?n=1", "take-2.flac?n=2"]);
  await act(async () => created[1].end());
  await advance(599);
  await click("transport.stop");
  await advance(1000);
  expect(created).toHaveLength(2);
  expect(player().state()).toMatchObject({ playing: null, paused: false, queued: [] });
  await click("transport.fromStart");
  expect(created[2]).not.toBe(created[0]);
  expect(order()).toEqual(["take-1.flac?n=1", "take-2.flac?n=2", "take-1.flac?n=1"]);
});

it("uses the new B", async () => {
  const book = pair();
  const b = book.chapters[0].blocks[1];
  b.takes.push(take(7, { key: "k2", file: "new.flac", cut: [0.25, 1.75] }));
  b.fx = "radio";
  b.mix = { gain_db: -3, fade_in: 0.1, fade_out: 0.2 };
  vi.mocked(speechApi.takeUrl).mockImplementation((_pid, file) => `${file}?fx=radio`);
  const click = await editor(book, true);
  await click("transport.fromStart");
  await click("speech.blockPanel", "b");
  const select = document.querySelector<HTMLSelectElement>('select[aria-label="speech.takes"]')!;
  await act(async () => {
    select.value = "7";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => created[0].end());
  await advance(299);
  expect(created).toHaveLength(1);
  await advance(1);
  expect(sources()).toEqual(["take-1.flac?fx=radio&n=1", "new.flac?fx=radio&n=7"]);
  expect(order()).toEqual(sources());
  expect(speechApi.takeUrl).toHaveBeenCalledWith("book", "new.flac", "radio", b.mix, [0.25, 1.75], "video");
  created[1].dispatchEvent(new Event("loadedmetadata"));
  expect(player().state()).toMatchObject({ playing: "b", take: 7, position: 0.25 });
});

it("skips deleted B", async () => {
  const click = await editor(sixBlocks(), true);
  await click("transport.fromStart");
  await click("speech.blockPanel", "b");
  await click("speech.deleteBlock");
  await act(async () => created[0].end());
  await advance(599);
  expect(created).toHaveLength(1);
  await advance(1);
  expect(sources()).toEqual(["take-1.flac?n=1", "take-3.flac?n=3"]);
  expect(player().state()).toMatchObject({ playing: "c", queued: ["d", "e", "f"] });
});

it("seeks a held cut then skips", async () => {
  const book = pair();
  book.chapters[0].blocks[0].takes[0].cut = [0.25, 1.75];
  const click = await editor(book, true);
  await click("transport.fromStart");
  await act(async () => player().set({ volume: 0.4, rate: 1.25 }));
  await click("transport.pause");
  await seek("0.5");
  await advance(119);
  expect(created).toHaveLength(1);
  await advance(1);
  expect(sources()).toEqual(["take-1.flac?n=1", "take-1.flac?n=1"]);
  expect(played).toHaveLength(1);
  const held = created[1];
  held.dispatchEvent(new Event("loadedmetadata"));
  expect(held).toMatchObject({ currentTime: 0.75, paused: true, volume: 0.4, playbackRate: 1.25 });
  await click("transport.resume");
  expect(played[1]).toBe(held);
  expect(held.currentTime).toBe(0.75);
  await click("transport.next");
  expect(held.paused).toBe(true);
  expect(held.onended).toBeNull();
  expect(created[2]).toMatchObject({ src: "take-2.flac?n=2", paused: false, volume: 0.4, playbackRate: 1.25 });
  expect(order()).toEqual(sources());
});

it.each(["C", "stop", "unmount"])("ignores late A: %s", async (target) => {
  const book = sixBlocks();
  book.chapters[0].blocks[0].takes[0].cut = [0.25, 1.5];
  const click = await editor(book, true);
  metadataReady = false;
  const start = deferPlay();
  await click("transport.fromStart");
  const a = created[0];
  await click("transport.pause");
  const resume = deferPlay();
  await click("transport.resume");
  const pause = vi.spyOn(a, "pause");
  const remove = vi.spyOn(a, "removeEventListener");
  metadataReady = true;
  if (target === "C") {
    const next = deferPlay();
    await click("transport.next");
    await click("transport.next");
    await act(async () => next.resolve());
  } else {
    await seek("1");
    if (target === "stop") await click("transport.stop");
    else await click.unmount();
  }
  expect(a.paused).toBe(true);
  expect(pause).toHaveBeenCalledTimes(1);
  expect(a.onended).toBeNull();
  expect(remove).toHaveBeenCalledWith("loadedmetadata", expect.any(Function));
  expect(remove).toHaveBeenCalledWith("timeupdate", expect.any(Function));
  await act(async () => {
    a.currentTime = 1.5;
    a.dispatchEvent(new Event("loadedmetadata"));
    a.dispatchEvent(new Event("timeupdate"));
    a.dispatchEvent(new Event("error"));
    a.dispatchEvent(new Event("ended"));
    a.end();
    start.reject(new Error("late start"));
    resume.reject(new Error("late resume"));
  });
  await advance(1000);
  expect(a.currentTime).toBe(1.5);
  expect(document.body.textContent).not.toMatch(/late start|late resume/);
  if (target === "C") {
    expect(sources()).toEqual(["take-1.flac?n=1", "take-2.flac?n=2", "take-3.flac?n=3"]);
    expect(created.filter((audio) => !audio.paused)).toEqual([created[2]]);
    expect(player().state()).toMatchObject({ playing: "c", paused: false, queued: ["d", "e", "f"] });
    await act(async () => created[2].end());
    await advance(300);
    expect(player().state()).toMatchObject({ playing: "d", queued: ["e", "f"] });
  } else {
    expect(created).toHaveLength(1);
    expect(a.paused).toBe(true);
    if (target === "stop") expect(player().state()).toMatchObject({ playing: null, queued: [] });
    else expect(document.querySelector('[aria-label="transport.label"]')).toBeNull();
  }
});

it("reports current errors except pause", async () => {
  const click = await editor(pair());
  const start = deferPlay();
  await click("transport.fromStart");
  await click("transport.pause");
  await act(async () => start.reject(new DOMException("held start", "AbortError")));
  expect(document.body.textContent).not.toContain("held start");
  expect(player().state()).toMatchObject({ playing: "a", paused: true });
  const resume = deferPlay();
  await click("transport.resume");
  expect(played[1]).toBe(created[0]);
  await act(async () => resume.reject(new Error("cannot play")));
  expect(document.body.textContent).toContain("cannot play");
  expect(created[0].paused).toBe(true);
  expect(player().state()).toMatchObject({ playing: null, queued: [] });
});

it("ends a row listen at the cut after holding and resuming with continuous off", async () => {
  const book = pair();
  book.chapters[0].blocks[0].takes[0].cut = [0.25, 1.5];
  const click = await editor(book);
  await click("speech.play", "a");
  const audio = played[0];
  audio.dispatchEvent(new Event("loadedmetadata"));
  expect(audio.currentTime).toBe(0.25);
  await click("transport.pause");
  audio.currentTime = 1.5;
  await act(async () => { audio.dispatchEvent(new Event("timeupdate")); });
  await click("transport.resume");
  await act(async () => { audio.dispatchEvent(new Event("timeupdate")); });
  await advance(1000);
  expect(audio.paused).toBe(true);
  expect(order()).toEqual(["take-1.flac?n=1", "take-1.flac?n=1"]);
});

it("plays only the selected start from the transport with continuous off", async () => {
  const click = await editor(pair());
  await click("transport.fromStart");
  await advance(1);
  await act(async () => played[0].end());
  await advance(1000);
  expect(order()).toEqual(["take-1.flac?n=1"]);
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("listens from here without changing the single-block preference", async () => {
  const click = await editor(pair());
  await click("speech.blockPanel", "a");
  await click("speech.playFromHere");
  await advance(1);
  await act(async () => played[0].end());
  await advance(1000);
  expect(order()).toEqual(["take-1.flac?n=1", "take-2.flac?n=2"]);
  expect(localStorage.getItem(CONTINUOUS_KEY)).toBeNull();
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("drops the pending advance when continuous is switched off in a held gap", async () => {
  const click = await editor(pair());
  await click("transport.continuous");
  expect(localStorage.getItem(CONTINUOUS_KEY)).toBe("1");
  await click("speech.play", "a");
  await act(async () => played[0].end());
  await advance(100);
  await click("transport.pause");
  await click("transport.continuous");
  expect(localStorage.getItem(CONTINUOUS_KEY)).toBe("0");
  await advance(1000);
  expect(order()).toEqual(["take-1.flac?n=1"]);
  expect(document.querySelector('[aria-label="transport.resume"]')).toBeNull();
  expect(document.querySelector('[aria-label="transport.stop"]')).toBeNull();
});

it("keeps the held take and its position but not its tail when switching off", async () => {
  const click = await editor(pair(), true);
  await click("transport.fromStart");
  played[0].currentTime = 1.25;
  await click("transport.pause");
  await click("transport.continuous");
  await click("transport.resume");
  expect(played[1]).toBe(played[0]);
  expect(played[1].currentTime).toBe(1.25);
  await act(async () => played[1].end());
  await advance(1000);
  expect(order()).toEqual(["take-1.flac?n=1", "take-1.flac?n=1"]);
});

it("shows the storage error but applies continuous to the current session", async () => {
  const click = await editor(pair());
  const storage = window.localStorage;
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => storage.getItem(key),
    setItem: () => { throw new Error("storage denied"); },
  });
  await click("transport.continuous");
  expect(document.body.textContent).toContain("storage denied");
  await click("transport.fromStart");
  await act(async () => played[0].end());
  await advance(299);
  expect(order()).toEqual(["take-1.flac?n=1"]);
  await advance(1);
  expect(order()).toEqual(["take-1.flac?n=1", "take-2.flac?n=2"]);
});

function mixedBook() {
  return project([
    block("old", "changed", [take(1)], { error: { key: "new", text: "failed" } }),
    block("hidden", "two", [take(2)], { hidden: true }),
    block("missing", "three"),
    block("ready", "four", [take(4)]),
    block("stale", "five", [take(5)], { speaker: "Ben", pause_ms: 4000 }),
    block("qc", "six", [take(6, { qc: {
      text_checked: true, wer: 1, words: 1, inserted: 0, deleted: 1, substituted: 0,
      heard: "", passed: false, similarity: null, similar: null, issues: [],
    } })]),
    block("failed", "seven", [take(7)]),
    block("empty", "eight", [take(8, { file: "" })]),
  ], {
    status: {
      old: { state: "failed", key: "new" }, hidden: { state: "ready", key: "k2" },
      missing: { state: "pending", key: "k3" }, ready: { state: "ready", key: "k4" },
      stale: { state: "stale", key: "k5" }, qc: { state: "failed", key: "k6" },
      failed: { state: "failed", key: "k7" }, empty: { state: "ready", key: "k8" },
    },
  });
}

it("passes an older failed take, hidden and missing rows, then plays only current audio including failed QC", async () => {
  const click = await editor(mixedBook(), true);
  await click("speech.play", "old");
  expect(order()).toEqual(["take-4.flac?n=4"]);
  await act(async () => played[0].end());
  await advance(299);
  expect(played).toHaveLength(1);
  await advance(1);
  expect(order()).toEqual(["take-4.flac?n=4", "take-6.flac?n=6"]);
  await act(async () => played[1].end());
  await advance(1000);
  expect(played).toHaveLength(2);
  expect(document.querySelector('[aria-label="transport.stop"]')).toBeNull();
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("moves in both directions over gaps and seeks held on the same compact scale", async () => {
  const click = await editor(mixedBook(), true);
  await click("transport.fromStart");
  await click("transport.next");
  await click("transport.prev");
  await click("transport.pause");
  const slider = document.querySelector<HTMLInputElement>('[aria-label="transport.position"]')!;
  expect(slider.max).toBe("4.3");
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, "2.8");
    slider.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await advance(150);
  expect(order()).toEqual(["take-4.flac?n=4", "take-6.flac?n=6", "take-4.flac?n=4"]);
  await click("transport.resume");
  played[3].dispatchEvent(new Event("loadedmetadata"));
  expect(played[3].src).toBe("take-6.flac?n=6");
  expect(played[3].currentTime).toBeCloseTo(0.5);
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("never starts an older take when no current tail exists, except for a single row preview", async () => {
  const click = await editor(mixedBook(), true);
  await click("speech.play", "failed");
  await advance(1200);
  expect(order()).toEqual([]);
  await click("transport.continuous");
  await click("speech.play", "old");
  await act(async () => played[0].end());
  await advance(1000);
  expect(order()).toEqual(["take-1.flac?n=1"]);
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("does not wait for an unrelated job or replay a session when synthesis finishes", async () => {
  const book = mixedBook();
  book.settings = settings({ autoplay: true });
  const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  let finish!: () => void;
  vi.mocked(followJob).mockImplementationOnce(() => new Promise<void>((resolve) => { finish = resolve; }));
  const click = await editor(book, true);
  await click("speech.voiceDirty");
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
  await click("transport.fromStart");
  await act(async () => played[0].end());
  await advance(300);
  await act(async () => played[1].end());
  await act(async () => finish());
  await advance(1000);
  expect(order()).toEqual(["take-4.flac?n=4", "take-6.flac?n=6"]);
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
  expect(peek).not.toHaveBeenCalled();
});

it("autoplays the fresh snapshot once if nobody started listening during synthesis", async () => {
  const book = pair();
  book.settings.autoplay = true;
  book.status!.a.state = "stale";
  const fresh = pair();
  vi.spyOn(speechApi, "peek").mockResolvedValue(fresh);
  vi.mocked(followJob).mockImplementationOnce(async () => undefined);
  const click = await editor(book);
  await click("speech.voiceDirty");
  expect(order()).toEqual(["take-1.flac?n=1"]);
  await act(async () => played[0].end());
  await advance(1);
  expect(order()).toEqual(["take-1.flac?n=1", "take-2.flac?n=2"]);
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
});

it("requires a current key and an actual QC problem for the failed-state exception", () => {
  const book = mixedBook();
  const qc = book.chapters[0].blocks[5];
  expect(currentPlaybackTake(book, qc)).toBe(qc.takes[0]);
  qc.takes[0].key = "obsolete";
  expect(currentPlaybackTake(book, qc)).toBeNull();
  qc.takes[0].key = "k6";
  qc.takes[0].qc!.passed = true;
  expect(currentPlaybackTake(book, qc)).toBeNull();
});

it("waits for an explicitly ordered run on bridge Listen from here, then passes the unresolved head", async () => {
  const book = pair();
  book.chapters[0].blocks[0] = block("a", "one");
  book.status!.a.state = "pending";
  book.settings.autoplay = true;
  let finish!: () => void;
  vi.mocked(followJob).mockImplementationOnce(() => new Promise<void>((resolve) => { finish = resolve; }));
  const click = await editor(book);
  await click("speech.voiceDirty");
  await act(async () => publish.mock.lastCall![0].player.play({ id: "a", on: true }));
  await advance(650);
  expect(played).toHaveLength(0);
  await act(async () => finish());
  await advance(300);
  await advance(1);
  expect(order()).toEqual(["take-2.flac?n=2"]);
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
});
