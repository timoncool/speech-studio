// @vitest-environment happy-dom
import { act, StrictMode } from "react";
import type { DragEndEvent } from "@dnd-kit/core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { api, JobCancelledError, WINDOW_ID } from "../src/lib/api";
import { CONTINUOUS_KEY } from "../src/lib/continuousPlayback";
import { openEditor } from "../src/lib/editorBridge";
import * as escape from "../src/lib/escape";
import { followJob } from "../src/lib/followJob";
import * as live from "../src/lib/livePlayback";
import { JOBS_CHANGED } from "../src/lib/mcpBridge";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import { useStore } from "../src/store";
import type {} from "../src/locales/additions/fk003";
import { block, project, settings, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";
import { mount } from "./support/mounted";

let model: EditorModel;
vi.mock("../src/components/speech/EditorView", () => ({
  renderEditor: (editor: EditorModel) => { model = editor; return null; },
}));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/lib/speech", async (original) => {
  const speech = await original<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});
vi.mock("../src/lib/engines", async (original) => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: () => [],
}));
vi.mock("../src/lib/voices", async (original) => ({
  ...await original<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

const created: Sound[] = [];
const heard: Sound[] = [];
let pending: Promise<void> | undefined;
class Sound extends EventTarget {
  currentTime = 0;
  duration = 2;
  readyState = 1;
  paused = true;
  volume = 1;
  playbackRate = 1;
  onended: (() => void) | null = null;
  readonly src: string;
  constructor(src: string) {
    super();
    this.src = src;
    created.push(this);
  }
  play() {
    expect(created.filter(other => !other.paused && other !== this)).toHaveLength(0);
    this.paused = false;
    heard.push(this);
    const result = pending;
    pending = undefined;
    return result ?? Promise.resolve();
  }
  pause() { this.paused = true; }
}

function book() {
  return project(["a", "b", "c"].map((id, i) => block(id, id, [take(i + 1, { file: id + ".wav" })])), {
    settings: settings({ autoplay: true, loudness: "off" }),
    status: { a: { state: "ready", key: "k1" }, b: { state: "ready", key: "k2" }, c: { state: "ready", key: "k3" } },
  });
}
function draft() {
  const p = book();
  p.status!.a.state = "stale";
  return p;
}
const ui = (pid: string) => <ProjectEditor pid={pid} onBack={vi.fn()} />;
async function editor(initial = draft(), continuous = false, strict = false) {
  if (continuous) localStorage.setItem(CONTINUOUS_KEY, "1");
  const studio = createFakeStudio({ book: initial, other: book() });
  vi.mocked(speechApi.get).mockImplementation(studio.speechApi.get);
  vi.mocked(speechApi.put).mockImplementation(studio.speechApi.put);
  const view = await mount(strict ? <StrictMode>{ui("book")}</StrictMode> : ui("book"));
  return { ...view, studio };
}
const player = () => openEditor()!.player;
const order = () => heard.map(sound => sound.src.split("/").at(-1));
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const end = () => act(async () => { created.at(-1)!.onended!(); });
const edit = (apply: (p: SpeechProject) => void) => act(() => model.edit(p => { apply(p); return p; }));

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("Audio", Sound);
  vi.stubGlobal("EventSource", class { close() {} });
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(useStore.getState(), "pushActivity").mockImplementation(() => {});
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "job" });
  vi.spyOn(speechApi, "queue").mockResolvedValue({ queue: [] });
  vi.mocked(followJob).mockReset().mockResolvedValue(undefined);
  pending = undefined;
  created.length = heard.length = 0;
  localStorage.removeItem(CONTINUOUS_KEY);
  localStorage.removeItem("speech-live-playback");
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("scope", async () => {
  const { studio } = await editor();
  const fetch = vi.fn(async () => Response.json(book(), { headers: { "x-project-rev": "51" } }));
  vi.stubGlobal("fetch", fetch);
  await act(async () => model.runSynth({ ids: ["c", "a"] }));
  expect(fetch).toHaveBeenCalledWith(expect.stringMatching(/\/projects\/book$/), { headers: { "x-speech-window": WINDOW_ID } });
  expect(studio.calls).toEqual([{ method: "get", pid: "book" }]);
  expect(model.project!.status!.a.state).toBe("stale");
  expect(model.timeline.entries.map(entry => entry.id)).toEqual(["a", "c"]);
  expect(player().state().queued).toEqual(["c"]);
  expect(order()).toEqual(["a.wav?n=1"]);
  await end();
  await advance(1);
  expect(order()).toEqual(["a.wav?n=1", "c.wav?n=3"]);
  await end();
  expect(created).toHaveLength(2);
});

it("no result", async () => {
  await editor(book());
  vi.spyOn(speechApi, "peek").mockResolvedValue(book());
  await act(async () => model.runSynth({ force: true }));
  expect(created).toHaveLength(0);
});

it("does not start playback when a peer activates an existing take during synthesis", async () => {
  const base = book();
  base.chapters[0].blocks[0].active = null;
  base.status!.a.state = "pending";
  await editor(base, true);
  const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(book());
  await act(async () => model.runSynth({ ids: ["a"] }));
  expect(peek).toHaveBeenCalledOnce();
  expect(created).toHaveLength(0);
  expect(player().state()).toMatchObject({ playing: null, queued: [] });
  expect(model.jobError).toBeNull();
});

it("peek failure", async () => {
  await editor();
  vi.spyOn(speechApi, "peek").mockRejectedValue(new Error("read failed"));
  await act(async () => model.runSynth({}));
  expect(model.jobError).toContain("read failed");
  expect(created).toHaveLength(0);
});

it("late reject", async () => {
  await editor(book(), true);
  const first = deferred<void>();
  pending = first.promise;
  act(() => model.listenFrom("a"));
  const ended = created[0].onended!;
  act(() => player().pause());
  act(() => player().play({}));
  act(() => ended());
  await act(async () => first.reject(new Error("old play")));
  expect(model.jobError).toBeNull();
  expect(created).toHaveLength(1);
  expect(heard).toEqual([created[0], created[0]]);
  expect(created[0].paused).toBe(false);
});

it("tail", async () => {
  await editor(draft(), true);
  vi.spyOn(speechApi, "peek").mockResolvedValue(book());
  await act(async () => model.runSynth({}));
  edit(p => { p.chapters[0].blocks[1].hidden = true; });
  expect(model.queue).toEqual(["c"]);
  act(() => model.undo());
  expect(model.queue).toEqual(["b", "c"]);
  await end();
  await advance(80);
  edit(p => {
    p.chapters[0].blocks.splice(1, 1);
    p.chapters[0].blocks[0].pause_ms = 200;
  });
  expect(model.timeline.entries.map(e => e.id)).toEqual(["a", "c"]);
  await advance(119);
  expect(created).toHaveLength(1);
  await advance(1);
  expect(order()).toEqual(["a.wav?n=1", "c.wav?n=3"]);
  await end();
  expect(model.playing).toBeNull();
});

it("scoped seek", async () => {
  await editor(draft(), true);
  vi.spyOn(speechApi, "peek").mockResolvedValue(book());
  await act(async () => model.runSynth({ ids: ["a", "c"] }));
  act(() => model.seekToProject(2.8));
  await advance(120);
  created[1].dispatchEvent(new Event("loadedmetadata"));
  expect(created[1].currentTime).toBeCloseTo(0.5);
  act(() => model.skip(-1));
  act(() => model.skip(1));
  expect(order()).toEqual(["a.wav?n=1", "c.wav?n=3", "a.wav?n=1", "c.wav?n=3"]);
  expect(created).toEqual(heard);
});

it("does not autoplay a legacy approved take when a forced batch observes a refreshed status", async () => {
  const base = draft();
  base.chapters[0].blocks.forEach(b => { b.review = "approved"; });
  expect(base.chapters[0].blocks[0].approved_take == null).toBe(true);
  await editor(base, true);
  const refreshed = structuredClone(base);
  refreshed.status!.a.state = "ready";
  vi.spyOn(speechApi, "peek").mockResolvedValueOnce(refreshed);
  await act(async () => model.runSynth({ force: true }));
  expect(created).toHaveLength(0);
  expect(order()).toEqual([]);
});

it("a forced batch only autoplays the stale unconfirmed take that became ready", async () => {
  const base = draft();
  base.chapters[0].blocks.forEach(b => { b.review = "approved"; });
  base.chapters[0].blocks[0].approved_take_inferred = true;
  base.status!.c.state = "skipped";
  await editor(base, true);
  const peek = vi.spyOn(speechApi, "peek");
  const unrelated = structuredClone(base);
  unrelated.chapters[0].blocks[1].takes[0].file = "other.wav";
  unrelated.status!.c.state = "ready";
  peek.mockResolvedValueOnce(unrelated).mockResolvedValueOnce(book());
  await act(async () => model.runSynth({ force: true }));
  expect(created).toHaveLength(0);
  await act(async () => model.runSynth({ force: true }));
  expect(model.timeline.entries.map(e => e.id)).toEqual(["a"]);
  expect(order()).toEqual(["a.wav?n=1"]);
  await end();
  await advance(1000);
  expect(created).toHaveLength(1);
});

it("WAV", async () => {
  const base = book();
  const fresh = book();
  fresh.chapters[0].blocks[0].takes[0].file = "new.wav";
  const waves = new Map<string, Uint8Array>();
  for (const [file, sample] of [["a.wav", 90], ["new.wav", 170]] as const) {
    const wav = new Uint8Array(44 + 16000);
    const view = new DataView(wav.buffer);
    const label = (at: number, s: string) => wav.set(new TextEncoder().encode(s), at);
    label(0, "RIFF");
    view.setUint32(4, wav.length - 8, true);
    label(8, "WAVEfmt ");
    view.setUint32(16, 16, true);
    view.setUint16(20, 1, true);
    view.setUint16(22, 1, true);
    view.setUint32(24, 8000, true);
    view.setUint32(28, 8000, true);
    view.setUint16(32, 1, true);
    view.setUint16(34, 8, true);
    label(36, "data");
    view.setUint32(40, 16000, true);
    wav.fill(sample, 44);
    waves.set(file, wav);
  }
  const played: number[][] = [];
  const play = Sound.prototype.play;
  vi.spyOn(Sound.prototype, "play").mockImplementation(function (this: Sound) {
    const file = this.src.split("/").at(-1)!.split("?")[0];
    const wav = new DataView(waves.get(file)!.buffer);
    this.duration = wav.getUint32(40, true) / wav.getUint32(28, true);
    played.push([this.duration, wav.getUint8(44)]);
    return play.call(this);
  });
  await editor(base);
  act(() => model.listenFrom("a"));
  await end();
  vi.spyOn(speechApi, "peek").mockResolvedValue(fresh);
  await act(async () => model.runSynth({ force: true, ids: ["a"] }));
  await end();
  await advance(2000);
  expect(order()).toEqual(["a.wav?n=1", "new.wav?n=1"]);
  expect(played).toEqual([[2, 90], [2, 170]]);
  expect(created).toEqual(heard);
});

it.each(["from", "queued", "cancelled", "skipped", "covered"])("job %s", async reason => {
  const base = draft();
  if (reason === "skipped") base.status!.a.state = "skipped";
  if (reason === "covered") vi.spyOn(escape, "coveringLayerOpen").mockReturnValue(true);
  await editor(base);
  if (reason === "queued") vi.mocked(speechApi.synth).mockResolvedValue({ job_id: "later", queued: 1 });
  if (reason === "cancelled") vi.mocked(followJob).mockRejectedValueOnce(new JobCancelledError());
  const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(book());
  await act(async () => model.runSynth(reason === "from" ? { from: "a" } : { ids: ["a"] }));
  expect(peek).not.toHaveBeenCalled();
  expect(created).toHaveLength(0);
  expect(model.jobError).toBeNull();
});

it.each(["stop", "pid", "manual", "off", "modal", "cancel", "unmount", "foreign"])("peek %s", async reason => {
  const view = await editor();
  const response = deferred<SpeechProject>();
  vi.spyOn(speechApi, "peek").mockReturnValue(response.promise);
  vi.spyOn(api, "cancelJob").mockResolvedValue({ id: "job", status: "cancelling" });
  let done!: Promise<void>;
  await act(async () => { done = model.runSynth({}); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  if (reason === "stop") act(() => model.stopAudio());
  if (reason === "pid") await view.rerender(ui("other"));
  if (reason === "manual") act(() => player().play({ id: "b" }));
  if (reason === "off") edit(p => { p.settings.autoplay = false; });
  if (reason === "modal") vi.spyOn(escape, "coveringLayerOpen").mockReturnValue(true);
  if (reason === "cancel") {
    const stop = view.container.querySelector<HTMLButtonElement>("button")!;
    expect(stop.textContent).toBe("speech.stop");
    expect(stop.classList.contains("bg-[var(--color-surface)]")).toBe(true);
    stop.focus();
    expect(document.activeElement).toBe(stop);
    await act(async () => { stop.click(); });
    expect(stop.isConnected).toBe(false);
  }
  if (reason === "unmount") await view.unmount();
  if (reason === "foreign") {
    vi.spyOn(api, "watchJob").mockResolvedValue(undefined);
    await act(async () => {
      window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { pid: "book", kind: "synth", job_id: "other" } }));
    });
    expect(api.watchJob).toHaveBeenCalledOnce();
  }
  await act(async () => { response.resolve(book()); await done; });
  expect(order()).toEqual(reason === "manual" ? ["b.wav?n=2"] : []);
  expect(created).toEqual(heard);
  expect(api.cancelJob).toHaveBeenCalledTimes(reason === "cancel" ? 1 : 0);
});

it.each(["success", "error"])("reverse %s", async outcome => {
  await editor();
  const old = deferred<SpeechProject>();
  const fresh = draft();
  fresh.status!.b.state = "ready";
  fresh.chapters[0].blocks[1].takes[0].file = "later.wav";
  vi.spyOn(speechApi, "peek").mockReturnValueOnce(old.promise).mockResolvedValueOnce(fresh);
  vi.mocked(speechApi.synth).mockResolvedValueOnce({ job_id: "one" }).mockResolvedValueOnce({ job_id: "two" });
  let done!: Promise<void>;
  await act(async () => { done = model.runSynth({}); });
  await act(async () => model.runSynth({ ids: ["b"] }));
  expect(vi.mocked(followJob).mock.calls.map(call => call[0])).toEqual(["one", "two"]);
  await act(async () => {
    if (outcome === "error") old.reject(new Error("obsolete"));
    else old.resolve(book());
    await done;
  });
  expect(order()).toEqual(["later.wav?n=2"]);
  expect(created).toHaveLength(1);
  expect(model.jobError).toBeNull();
});

it("edits", async () => {
  const base = draft();
  base.chapters[0].blocks[1].takes.push(take(4, { key: "k2", file: "trim.wav", cut: [0.5, 1.5] }));
  await editor(base, true);
  const response = deferred<SpeechProject>();
  vi.spyOn(speechApi, "peek").mockReturnValue(response.promise);
  let done!: Promise<void>;
  await act(async () => { done = model.runSynth({}); });
  const fresh = book();
  fresh.chapters[0].blocks[0].takes[0].file = "fresh.wav";
  edit(p => {
    const [a, b, c] = p.chapters[0].blocks;
    a.pause_ms = 120;
    b.active = b.pinned = 4;
    c.text = "revised";
  });
  await act(async () => { response.resolve(fresh); await done; });
  expect(order()).toEqual(["fresh.wav?n=1"]);
  expect(model.timeline.total).toBeCloseTo(3.12);
  expect(model.queue).toEqual(["b"]);
  await end();
  await advance(119);
  expect(created).toHaveLength(1);
  await advance(1);
  created[1].dispatchEvent(new Event("loadedmetadata"));
  expect(created[1].currentTime).toBe(0.5);
  expect(order()).toEqual(["fresh.wav?n=1", "trim.wav?n=4"]);
  act(() => model.pauseAudio());
  edit(p => { p.chapters[0].blocks[1].voice = "different"; });
  act(() => model.resumeAudio());
  expect(created.every(a => a.paused)).toBe(true);
});

class Stream {
  static all: Stream[] = [];
  onmessage!: (message: { data: string }) => void;
  url: string;
  close = vi.fn();
  constructor(url: string) { this.url = url; Stream.all.push(this); }
  send(event: live.LiveEvent) { this.onmessage({ data: JSON.stringify(event) }); }
}

class Piece {
  buffer!: { samples: Float32Array };
  onended!: () => void;
  connect() {}
  start = vi.fn();
  stop = vi.fn();
}

class Context {
  static all: Context[] = [];
  nodes: Piece[] = [];
  state = "running";
  currentTime = 0;
  destination = {};
  close = vi.fn();
  constructor() { Context.all.push(this); }
  createAnalyser() { return { connect: (next: unknown) => next }; }
  createGain() { return { gain: { value: 1 }, connect() {} }; }
  createBuffer(_channels: number, length: number, rate: number) {
    return {
      duration: length / rate, samples: new Float32Array(length),
      copyToChannel(samples: Float32Array) { this.samples.set(samples); },
    };
  }
  createBufferSource() {
    const node = new Piece();
    this.nodes.push(node);
    return node;
  }
}

function liveSetup() {
  Stream.all = [];
  Context.all = [];
  vi.stubGlobal("EventSource", Stream);
  vi.stubGlobal("AudioContext", Context);
  live.setLivePlaybackEnabled(true);
  const hook = vi.spyOn(live, "useLivePlayback");
  return () => hook.mock.results.at(-1)!.value as ReturnType<typeof live.useLivePlayback>;
}

const chunk = (attempt: number | undefined, from: number, ...samples: number[]) => ({
  kind: "chunk" as const, project: "book", block: "a", sr: 4, attempt, from,
  data: btoa(String.fromCharCode(...new Uint8Array(new Float32Array(samples).buffer))),
});

it("Live", async () => {
  const controller = liveSetup();
  const view = await editor(book(), true, true);
  const first = controller();
  const stream = Stream.all.at(-1)!;
  expect(stream.url).toMatch(/\/speech\/live$/);
  stream.send({ kind: "start", project: "book", block: "a", attempt: 1 });
  stream.send(chunk(1, 60, 1, 2));
  stream.send(chunk(1, 61, 2, 3));
  expect(first.speaking).toBe(true);
  const graph = Context.all[0];
  expect(graph.nodes.flatMap(n => Array.from(n.buffer.samples))).toEqual([1, 2, 3]);
  expect(graph.nodes[1].start).toHaveBeenCalledWith(0.55);
  const play = vi.spyOn(Sound.prototype, "play");
  act(() => model.listenFrom("a"));
  expect(controller()).toBe(first);
  for (const node of graph.nodes) expect(node.stop.mock.invocationCallOrder[0]).toBeLessThan(play.mock.invocationCallOrder[0]);
  expect(first.speaking).toBe(false);
  act(() => { model.pauseAudio(); model.seekToProject(2.5); });
  stream.send(chunk(1, 63, 4));
  stream.send({ kind: "rewind", project: "book", block: "a", attempt: 2, from: 61 });
  stream.send(chunk(2, 61, 9));
  stream.send({ ...chunk(3, 0, 8), block: "b" });
  await advance(120);
  expect(created[1].paused).toBe(true);
  stream.send({ kind: "end", project: "book", block: "a", attempt: 1, ok: true, first_ms: 0 });
  act(() => model.stopAudio());
  stream.send(chunk(2, 62, 8));
  stream.send({ kind: "rewind", project: "book", block: "a", attempt: 3, from: 61 });
  stream.send(chunk(3, 61, 7));
  expect(graph.nodes).toHaveLength(2);
  stream.send({ kind: "start", project: "book", block: "a", attempt: 4 });
  stream.send(chunk(4, 0, 5));
  graph.nodes[0].onended();
  expect(first.speaking).toBe(true);
  expect(Array.from(graph.nodes[2].buffer.samples)).toEqual([5]);
  await view.rerender(<StrictMode>{ui("other")}</StrictMode>);
  expect(first.speaking).toBe(false);
  expect(graph.close).toHaveBeenCalledOnce();
  const other = controller();
  const next = Stream.all.at(-1)!;
  const legacy = { ...chunk(undefined, 0, 6), project: "other", from: undefined };
  stream.send(legacy);
  expect(Context.all).toHaveLength(1);
  next.send({ kind: "start", project: "other", block: "a" });
  next.send(legacy);
  first.stop();
  expect(other.speaking).toBe(true);
  expect(Context.all[1].nodes[0].stop).not.toHaveBeenCalled();
  live.setLivePlaybackEnabled(false);
  expect(other.speaking).toBe(false);
  live.setLivePlaybackEnabled(true);
  next.send({ ...legacy, block: "b" });
  const active = Stream.all.at(-1)!;
  active.send({ kind: "start", project: "other", block: "a" });
  active.send(legacy);
  expect(other.speaking).toBe(true);
  expect(Context.all[1].nodes).toHaveLength(2);
  await view.unmount();
  active.send({ ...legacy, block: "c" });
  expect(Context.all[1].close).toHaveBeenCalledOnce();
  expect(Context.all).toHaveLength(2);
  expect(other.speaking).toBe(false);
  expect(order()).toEqual(["a.wav?n=1"]);
});

it("Live cancel", async () => {
  const controller = liveSetup();
  const view = await editor();
  const peer = new live.LivePlayer("other");
  const aloud = new live.LivePlayer(null);
  const off = live.onLiveEvents(e => { peer.handle(e); aloud.handle(e); }, true);
  try {
    const stream = Stream.all.at(-1)!;
    expect(stream.url.endsWith(`/speech/live?aloud=1&window=${WINDOW_ID}`)).toBe(true);
    const job = deferred<void>();
    vi.mocked(followJob).mockReturnValue(job.promise);
    vi.spyOn(api, "cancelJob").mockResolvedValue({ id: "job", status: "cancelling" });
    const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(book());
    let done!: Promise<void>;
    await act(async () => { done = model.runSynth({}); });
    stream.send({ kind: "start", project: "book", block: "a", attempt: 1 });
    stream.send(chunk(1, 0, 1));
    stream.send({ ...chunk(1, 0, 2), project: "other" });
    stream.send({ ...chunk(1, 0, 3), aloud: true });
    expect(controller().speaking).toBe(true);
    await act(async () => model.stopSynth());
    if (model.groupStop) await act(async () => { model.groupStop?.confirm(); });
    await act(async () => { job.resolve(); await done; });
    stream.send(chunk(1, 1, 4));
    expect(peek).not.toHaveBeenCalled();
    expect(controller().speaking).toBe(false);
    expect(peer.speaking && aloud.speaking).toBe(true);
    expect(created).toHaveLength(0);
    await view.unmount();
    stream.send({ ...chunk(2, 0, 5), block: "b" });
    expect(Context.all).toHaveLength(3);
    expect(peer.speaking && aloud.speaking).toBe(true);
  } finally {
    off();
    peer.close();
    aloud.close();
  }
});

it("pid switch", async () => {
  const view = await editor(book(), true, true);
  const old = model;
  const pendingPlay = deferred<void>();
  pending = pendingPlay.promise;
  act(() => model.listenFrom("a"));
  const ended = created[0].onended!;
  act(() => model.seekToProject(2.8));
  await view.rerender(<StrictMode>{ui("other")}</StrictMode>);
  expect(created[0]).toMatchObject({ paused: true, onended: null });
  expect(player().state()).toMatchObject({ playing: null, take: null, paused: false, queued: [] });
  act(() => model.listenFrom("a"));
  await act(async () => {
    old.stopAudio();
    old.listenFrom("b");
    ended();
    pendingPlay.reject(new Error("old project"));
  });
  await advance(1000);
  expect(model.jobError).toBeNull();
  expect(created).toHaveLength(2);
  expect(created[1].src).toContain("/projects/other/takes/a.wav");
  expect(created[1].paused).toBe(false);
  expect(player().state()).toMatchObject({ playing: "a", queued: ["b", "c"] });
  await view.unmount();
  expect(created[1]).toMatchObject({ paused: true, onended: null });
});

it("invalid source", async () => {
  await editor(book(), true);
  act(() => model.listenFrom("a"));
  const ended = created[0].onended!;
  act(() => model.seekToProject(4.8));
  edit(p => { p.status!.a.state = "stale"; });
  expect(created[0]).toMatchObject({ paused: true, onended: null });
  expect(player().state()).toMatchObject({ playing: null, queued: ["b", "c"] });
  act(() => ended());
  await advance(299);
  expect(created).toHaveLength(1);
  await advance(1);
  expect(order()).toEqual(["a.wav?n=1", "b.wav?n=2"]);
  act(() => model.pauseAudio());
  edit(p => { p.status!.b.key = "obsolete"; });
  expect(created[1].onended).toBeNull();
  expect(player().state()).toMatchObject({ playing: null, paused: true, queued: ["c"] });
  await advance(500);
  expect(created).toHaveLength(2);
  act(() => player().play({}));
  await advance(300);
  expect(order()).toEqual(["a.wav?n=1", "b.wav?n=2", "c.wav?n=3"]);
});

it("drag undo", async () => {
  await editor();
  vi.spyOn(speechApi, "peek").mockResolvedValue(book());
  await act(async () => model.runSynth({}));
  const event: DragEndEvent = {
    activatorEvent: new KeyboardEvent("keydown", { key: "ArrowUp" }),
    active: { id: "c", data: { current: {} }, rect: { current: { initial: null, translated: null } } },
    over: { id: "b", data: { current: {} }, rect: new DOMRect(0, 40, 200, 40), disabled: false },
    delta: { x: 0, y: -40 },
    collisions: [{ id: "b" }],
  };
  const start = () => model.onDragStart(event);
  const drop = () => model.onDragEnd(event);
  act(() => {
    model.onDragPending({ id: "c", initialCoordinates: { x: 10, y: 100 }, constraint: { distance: 6 } });
    start();
    model.clearDrag();
    drop();
    start();
    model.onDragEnd({ ...event, over: null });
  });
  expect(model.queue).toEqual(["b", "c"]);
  act(() => { start(); drop(); });
  expect(model.queue).toEqual(["c", "b"]);
  await end();
  await advance(1);
  expect(order()).toEqual(["a.wav?n=1", "c.wav?n=3"]);
  act(() => model.undo());
  expect(model.queue).toEqual(["b"]);
  await end();
  await advance(1);
  await end();
  expect(order()).toEqual(["a.wav?n=1", "c.wav?n=3", "b.wav?n=2"]);
  expect(created).toHaveLength(3);
});

it("gap", async () => {
  const base = book();
  const blocks = base.chapters[0].blocks;
  blocks[0].takes[0].cut = [0.5, 1.5];
  blocks[1].speaker = "different";
  blocks[1].hidden = true;
  base.chapters.push({ id: "two", title: "", blocks: blocks.splice(2) });
  await editor(base, true);
  act(() => model.listenFrom("a"));
  expect(model.timeline.total).toBe(5);
  act(() => { model.seekToProject(2.7); model.pauseAudio(); });
  await advance(120);
  expect(model.waitAt).toBeCloseTo(2.7);
  await advance(2000);
  expect(created).toHaveLength(1);
  act(() => model.resumeAudio());
  await advance(100);
  act(() => model.changeRate(2));
  await advance(99);
  expect(created).toHaveLength(1);
  await advance(1);
  expect(order()).toEqual(["a.wav?n=1", "c.wav?n=3"]);
  act(() => model.skip(-1));
  created[2].dispatchEvent(new Event("loadedmetadata"));
  expect(created[2]).toMatchObject({ currentTime: 0.5, playbackRate: 2 });
  expect(order()).toEqual(["a.wav?n=1", "c.wav?n=3", "a.wav?n=1"]);
});

it("A/B", async () => {
  const base = book();
  base.chapters[0].blocks[0].takes.push(take(8, { file: "alt.wav", duration: 5 }));
  await editor(base, true);
  act(() => player().play({ id: "a", take: 8 }));
  act(() => { player().seek(0.5); player().pause(); });
  act(() => model.seekToProject(1.5));
  await advance(250);
  expect(player().state()).toMatchObject({ playing: "a", take: 8, position: 1.5, paused: true, queued: [] });
  act(() => player().play({}));
  await end();
  await advance(500);
  expect(order()).toEqual(["alt.wav?n=8", "alt.wav?n=8"]);
  expect(created).toHaveLength(1);
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("media", async () => {
  const view = await editor(book(), true);
  act(() => model.listenFrom("a"));
  act(() => player().set({ volume: 0.3 }));
  const ended = created[0].onended!;
  act(() => { model.seekToProject(4); model.playMedia("part.wav", [0.4, 1.2]); });
  const clip = created[1];
  clip.dispatchEvent(new Event("loadedmetadata"));
  expect(clip).toMatchObject({ volume: 0.3, currentTime: 0.4, paused: false });
  act(() => {
    ended();
    clip.currentTime = 1.2;
    clip.dispatchEvent(new Event("timeupdate"));
  });
  await advance(1000);
  expect(clip.paused).toBe(true);
  expect(created).toHaveLength(2);
  expect(clip.src).toBe(speechApi.mediaUrl("book", "part.wav"));
  act(() => model.playMedia("next.wav", [0, 2]));
  act(() => { created[2].dispatchEvent(new Event("error")); });
  expect(model.jobError).toContain("MediaError");
  expect(created[2].paused).toBe(true);
  act(() => model.listenFrom("a"));
  act(() => model.seekToProject(4));
  await view.unmount();
  await advance(1000);
  expect(created).toHaveLength(4);
  expect(created.every(a => a.paused)).toBe(true);
});
