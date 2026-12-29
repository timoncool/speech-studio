import "./support/initialLanguage";
import { act, StrictMode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { api, journalApi, resetProjectRevisions, type JobSnapshot } from "../src/lib/api";
import { speechApi } from "../src/lib/speech";
import * as consent from "../src/lib/cloudConsent";
import * as speechProject from "../src/lib/useSpeechProject";
import { JOBS_CHANGED, PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { playSfx } from "../src/lib/sfx";
import { useStore } from "../src/store";
import BridgeHost from "../src/components/BridgeHost";
import { mount } from "./support/mounted";
import { block, take, project } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";

vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(), useEngines: () => [],
}));
vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));
vi.mock("../src/components/speech/BlockRow", () => ({ default: () => null, ChapterVoicePicker: () => null }));
vi.mock("../src/components/speech/BlockDictation", () => ({ default: ({ children }: { children: React.ReactNode }) => children }));
let model: EditorModel;
vi.mock("../src/components/speech/EditorView", async importOriginal => {
  const { renderEditor } = await importOriginal<typeof import("../src/components/speech/EditorView")>();
  return { renderEditor: (value: EditorModel) => { model = value; return renderEditor(value); } };
});

const failed = take(2, { cut: [0, 1], qc: { passed: false, issues: ["tail"], words: 1, inserted: 0, deleted: 1,
  substituted: 0, heard: "", wer: 1, text_checked: true, similarity: null, similar: null } });
const book = project([], {
  chapters: [
    { id: "one", title: "One", blocks: [block("a", "A", [take(1), take(2)]), block("h", "H", [take(1)], { hidden: true })] },
    { id: "two", title: "Two", blocks: [block("b", "B", [take(1), failed], { active: 2 }),
      block("old", "Old", [failed]), block("missing", "Missing"), block("skip", "Skip", [take(1)])] },
  ],
  status: { a: { state: "ready", key: "k1" }, h: { state: "ready", key: "k1" }, b: { state: "failed", key: "k2" },
    old: { state: "failed", key: "old" }, missing: { state: "ready", key: "k1" }, skip: { state: "skipped", key: "k1" } },
});
const running: JobSnapshot = { id: "run", kind: "synth", pid: "p", status: "running", stage: "voice", msg: "half", pct: 50, started_at: 90000 };
const queued: JobSnapshot = { ...running, id: "wait", status: "queued", position: 1 };
const streams: Stream[] = [];
class Stream {
  onmessage!: (m: { data: string }) => void;
  onerror!: () => void;
  close = vi.fn();
  readonly url: string;
  constructor(url: string) { this.url = url; streams.push(this); }
  send(data: unknown) { this.onmessage({ data: JSON.stringify(data) }); }
}
const editor = (pid: string) => <StrictMode><ProjectEditor pid={pid} onBack={vi.fn()} /></StrictMode>;
function notice(job_id: string, pid = "p") {
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", pid, kind: "synth", job_id, by: "agent" } }));
}
beforeEach(() => {
  resetProjectRevisions();
  vi.clearAllMocks();
  vi.useFakeTimers();
  vi.setSystemTime(100000);
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__APP_VERSION__", "test");
  vi.stubGlobal("EventSource", Stream);
  streams.length = 0;
  vi.spyOn(journalApi, "write").mockResolvedValue({ id: 1, at: 0, source: "studio", tone: "work", verb: "", kind: "", target: "", text: "" });
  useStore.setState(useStore.getInitialState());
  const studio = createFakeStudio({ p: { ...book, settings: { ...book.settings, autoplay: true } }, other: project([]) });
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/jobs/run") return Response.json({ ...running, pct: 60 });
    const match = /^\/projects\/(p|other)$/.exec(path);
    if (!match) throw new Error(path);
    return Response.json(await studio.speechApi.get(match[1]), { headers: { "x-project-rev": "1" } });
  }));
  vi.spyOn(speechApi, "put").mockImplementation(studio.speechApi.put);
  vi.spyOn(speechApi, "queue").mockResolvedValue({ queue: [] });
  vi.spyOn(api, "cancelJob").mockResolvedValue({ id: "run", status: "cancelling" });
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("counts the whole book during a suffix run and after reload", async () => {
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  const view = await mount(editor("p"));
  await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  expect(model.error).toBeFalsy();
  expect(model.project?.name).toBe(book.name);
  await act(async () => { void model.runSynth({ from: "b", force: true }); });
  expect(model.jobError).toBeNull();
  expect(streams.map(stream => stream.url)).toEqual([expect.stringContaining("/jobs/run/events")]);
  await act(async () => { notice("run"); notice("wait"); });
  expect(model.job).toMatchObject({ id: "run", forced: true, suffix: expect.arrayContaining(["b"]) });
  expect(view.container.textContent).toContain(model.t("speech.readyOf", { ready: 2, total: 4 }));
  expect(model.stateOf(model.blocks.find(b => b.id === "b")!)).toBe("failed");
  expect(model.countOf("problem")).toBe(2);
  expect(model.dirty).toBe(2);
  await act(async () => { model.setShownState("problem"); });
  expect(model.shownBlocks.map(b => b.id)).toEqual(["b", "old"]);
  expect(view.container.textContent).toContain(model.t("speech.readyOf", { ready: 2, total: 4 }));
  expect(streams).toHaveLength(1);
  await act(async () => { streams[0].send({ type: "progress", stage: "voice", pct: 50 }); });
  await view.unmount();
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(api.cancelJob).not.toHaveBeenCalled();
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [queued, { ...running, pid: "other", id: "wrong" }, running], project_job: null });
  const reopened = await mount(editor("p"));
  expect(model.job?.id).toBe("run");
  expect(reopened.container.textContent).toContain(model.t("speech.readyOf", { ready: 2, total: 4 }));
  expect(useStore.getState().progress).toMatchObject({ since: 90000, eta: 10 });
  await act(async () => { notice("run"); notice("wait"); notice("foreign", "other"); });
  expect(streams).toHaveLength(2);
  const stream = streams[1];
  expect(stream.url).toContain("/jobs/run/events");
  await act(async () => { stream.onerror(); await vi.advanceTimersByTimeAsync(0); });
  expect(useStore.getState().progress).toMatchObject({ pct: 60, since: 90000, eta: 7 });
  const stop = Array.from(reopened.container.querySelectorAll("button")).find(b => b.textContent === model.t("speech.stop"));
  await act(async () => { stop!.click(); });
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [], project_job: null });
  await act(async () => { stream.send({ type: "cancelled" }); });
  expect(model.job).toBeNull();
  expect(useStore.getState().activities.filter(a => a.kind === "done")).toHaveLength(1);
  expect(stream.close).toHaveBeenCalledOnce();
  const polls = vi.mocked(speechApi.queue).mock.calls.length;
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(speechApi.queue).toHaveBeenCalledTimes(polls);
  await reopened.unmount();
});

it("invalidates autoplay during a foreign handoff", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let resolve!: () => void;
  const pending = new Promise<void>(finish => { resolve = finish; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => {
    await pending;
    throw new Error("obsolete peek");
  });
  await act(async () => { void model.runSynth({ force: true }); });
  expect(model.job?.candidates?.size).toBeGreaterThan(0);
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { notice("run"); });
  await act(async () => { resolve(); });
  expect(model.jobError).toBeNull();
  expect(model.job?.id).toBe("run");
  expect(streams).toHaveLength(2);
  expect(streams[1].close).not.toHaveBeenCalled();
  await view.unmount();
  expect(streams[1].close).toHaveBeenCalledOnce();
});

it("retains a local suffix across offline discovery", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  await act(async () => { void model.runSynth({ from: "b", force: true }); });
  const original = model.job;
  expect(original?.suffix).toContain("b");
  streams[0].send({ type: "progress", stage: "voice", pct: 50, msg: "half" });
  for (let attempt = 0; attempt < 3; attempt++) vi.mocked(fetch).mockRejectedValueOnce(new Error("offline"));
  vi.mocked(api.jobs).mockRejectedValueOnce(new Error("offline")).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(model.job).toBe(original);
  expect(playSfx).not.toHaveBeenCalled();
  expect(useStore.getState().activities.some(a => a.kind === "error")).toBe(false);
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } }));
  });
  expect(streams).toHaveLength(2);
  expect(model.job).toBe(original);
  expect(useStore.getState().progress).toMatchObject({ stage: "voice", pct: 50, since: 90000, eta: 25 });
  expect(speechApi.synth).toHaveBeenCalledOnce();
  await act(async () => { streams[1].send({ type: "done" }); });
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
  await view.unmount();
});

it.each(["bridge-first", "editor-first"])("leases progress and start ownership during %s recovery", async order => {
  const host = await mount(<BridgeHost />);
  if (order === "bridge-first") await act(async () => { notice("run"); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  if (order === "editor-first") await act(async () => { notice("run"); });
  const progress = useStore.getState().progress;
  expect(progress).toMatchObject({ pct: 50, since: 90000, eta: 10 });
  const starts = () => useStore.getState().activities.filter(a => a.kind === "agent").length;
  const count = starts();
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockRejectedValueOnce(new Error("offline")).mockImplementation(async () => {
    await pending;
    return { jobs: [running], project_job: null };
  });
  vi.mocked(fetch).mockRejectedValue(new Error("offline"));
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(useStore.getState().progress).toEqual(progress);
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  await act(async () => { notice("other", "other"); });
  streams[1].send({ type: "queued", position: 2 });
  expect(useStore.getState().progress).toEqual(progress);
  useStore.getState().pushActivity("intervening");
  await act(async () => { notice("run"); notice("run"); });
  expect(starts()).toBe(count + 1);
  expect(streams).toHaveLength(3);
  await act(async () => { finish(); });
  await act(async () => { streams[2].send({ type: "done" }); });
  expect(useStore.getState().activities.filter(a => a.kind === "done")).toHaveLength(1);
  await view.unmount();
  await host.unmount();
  for (const stream of streams) expect(stream.close).toHaveBeenCalledOnce();
});

it.each([
  ["bridge", "editor"], ["editor", "editor"], ["bridge", "bridge"], ["editor", "bridge"],
])("restores both interests after %s attaches first and %s leaves", async (first, leaving) => {
  const host = await mount(<BridgeHost />);
  if (first === "bridge") await act(async () => { notice("run"); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  if (first === "editor") await act(async () => { notice("run"); });
  const starts = useStore.getState().activities.filter(a => a.kind === "agent").length;
  for (let cycle = 1; cycle <= 2; cycle++) {
    for (let i = 0; i < 3; i++) vi.mocked(fetch).mockRejectedValueOnce(new Error("offline"));
    await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
    expect(streams).toHaveLength(cycle + 1);
    expect(streams[cycle - 1].close).toHaveBeenCalledOnce();
  }
  const stream = streams[2];
  await (leaving === "editor" ? view : host).unmount();
  try {
    expect(stream.close).not.toHaveBeenCalled();
    await act(async () => { stream.send({ type: "progress", stage: "voice", pct: 75 }); });
    expect(useStore.getState().progress.pct).toBe(75);
    await act(async () => { stream.send({ type: "done" }); });
    expect(useStore.getState().activities.filter(a => a.kind === "agent")).toHaveLength(starts);
    expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "done")).toHaveLength(1);
    expect(playSfx).toHaveBeenCalledTimes(leaving === "editor" ? 0 : 1);
  } finally {
    await (leaving === "editor" ? host : view).unmount();
  }
  expect(stream.close).toHaveBeenCalledOnce();
  expect(streams).toHaveLength(3);
});

it("hands reconnect to the bridge if the editor leaves during discovery", async () => {
  const host = await mount(<BridgeHost />);
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  await act(async () => { notice("run"); });
  vi.mocked(api.jobs).mockRejectedValue(new Error("offline"));
  vi.mocked(fetch).mockRejectedValue(new Error("offline"));
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(streams).toHaveLength(1);
  await view.unmount();
  expect(streams).toHaveLength(2);
  await act(async () => { streams[1].send({ type: "done" }); });
  expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "done")).toHaveLength(1);
  expect(playSfx).not.toHaveBeenCalled();
  await host.unmount();
  await vi.advanceTimersByTimeAsync(10000);
  expect(streams).toHaveLength(2);
  expect(streams[1].close).toHaveBeenCalledOnce();
});

it("releases the recovery lease on a project switch", async () => {
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  for (let attempt = 0; attempt < 3; attempt++) vi.mocked(fetch).mockRejectedValueOnce(new Error("offline"));
  vi.mocked(api.jobs).mockRejectedValueOnce(new Error("offline"));
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(useStore.getState().progress).toMatchObject({ pct: 50, since: 90000, eta: 10 });
  await view.rerender(editor("other"));
  expect(useStore.getState().progress).toMatchObject({ stage: "", pct: null, eta: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(streams).toHaveLength(1);
  await view.unmount();
});

it("restores a running snapshot after a full store reset without persisting replay", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  streams[0].send({ type: "progress", stage: "voice", msg: "half", pct: 50 });
  await view.unmount();
  useStore.setState(useStore.getInitialState());
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const reopened = await mount(editor("p"));
  expect(useStore.getState().progress).toMatchObject({ msg: "half", pct: 50, eta: 10 });
  streams[1].send({ type: "progress", stage: "voice", msg: "half", pct: 50 });
  streams[1].send({ type: "progress", stage: "voice", msg: "next", pct: 60 });
  expect(vi.mocked(journalApi.write).mock.calls.filter(([tone]) => tone === "work").map(([, msg]) => msg)).toEqual(["half", "next"]);
  await reopened.unmount();
});

it("restores silently when the bridge subscribed before journal loading", async () => {
  const host = await mount(<BridgeHost />);
  await act(async () => { notice("run"); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  expect(useStore.getState().progress.pct).toBe(50);
  expect(journalApi.write).not.toHaveBeenCalledWith("work", "half");
  await view.unmount();
  await host.unmount();
});

it("times out stalled notice validation and releases the completed job", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(api.jobs).mockImplementationOnce(() => new Promise<Awaited<ReturnType<typeof api.jobs>>>(() => {}));
  await act(async () => { notice("run"); });
  const signal = vi.mocked(api.jobs).mock.calls.at(-1)![1];
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(6000); });
  expect(signal?.aborted).toBe(true);
  expect(model.job).toBeNull();
  expect(speechApi.peek).not.toHaveBeenCalled();
  await view.unmount();
});

it.each(["switch", "terminal", "unmount", "replacement"])("aborts the queue fetch on %s", async reason => {
  vi.mocked(speechApi.queue).mockRestore();
  const original = vi.mocked(fetch).getMockImplementation()!;
  const requests: AbortSignal[] = [];
  vi.mocked(fetch).mockImplementation((input, init) => {
    if (!String(input).endsWith("/projects/p/queue")) return original(input, init);
    const signal = init!.signal!;
    requests.push(signal);
    return new Promise<Response>((_, reject) => {
      signal.addEventListener("abort", () => reject(signal.reason), { once: true });
    });
  });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  expect(requests).toHaveLength(1);
  expect(requests[0].aborted).toBe(false);
  if (reason === "switch") await view.rerender(editor("other"));
  else if (reason === "terminal") await act(async () => { streams[0].send({ type: "done" }); });
  else if (reason === "replacement") {
    vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "next" });
    await act(async () => { void model.runSynth({ ids: ["b"] }); });
    expect(requests).toHaveLength(2);
    expect(requests[1].aborted).toBe(false);
  } else await view.unmount();
  const cancelled = requests[0].aborted;
  if (reason !== "unmount") await view.unmount();
  expect(cancelled).toBe(true);
  expect(requests.every(request => request.aborted)).toBe(true);
  expect(api.cancelJob).not.toHaveBeenCalled();
});

it("resumes queue polling after a stalled read and ignores its late response", async () => {
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  const item = { n: 1, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockImplementationOnce(async () => { await delayed; return { queue: [] }; })
    .mockResolvedValue({ queue: [item] });
  const view = await mount(editor("p"));
  await act(async () => { await vi.advanceTimersByTimeAsync(6500); });
  expect(model.synthQueue).toEqual([item]);
  await act(async () => { release(); });
  expect(model.synthQueue).toEqual([item]);
  expect(model.jobError).toBeNull();
  await view.unmount();
});

it.each(["current", "captured"])("cancels the pending autoplay continuation via %s Stop", async binding => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => {
    await pending;
    throw new Error("obsolete autoplay");
  });
  await act(async () => { void model.runSynth({ force: true }); });
  const stop = model.stopSynth;
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  expect(model.job).toBeNull();
  await act(async () => {
    await (binding === "current" ? model.stopSynth() : stop());
    release();
  });
  expect(model.jobError).toBeNull();
  expect(api.cancelJob).not.toHaveBeenCalled();
  await view.unmount();
});

it.each([true, false, "manual"] as const)("renders a working pending autoplay Stop: click=%s", async click => {
  const play = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("Audio", class extends EventTarget {
    play = play;
    pause = vi.fn();
    load = vi.fn();
    removeAttribute = vi.fn();
    currentTime = 0;
    readyState = 1;
    duration = 2;
  });
  const view = await mount(editor("p"));
  const fresh = structuredClone(book);
  fresh.chapters[0].blocks[0].takes.forEach(take => { take.file = "new.wav"; });
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await pending; return fresh; });
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  const stop = Array.from(view.container.querySelectorAll("button")).find(button => button.textContent?.trim() === model.t("speech.stop"));
  expect(stop).toBeTruthy();
  if (click === "manual") {
    await act(async () => { model.listenFrom("a"); });
    expect(stop!.isConnected).toBe(false);
    expect(play).toHaveBeenCalledOnce();
  } else if (click) await act(async () => { stop!.click(); });
  await act(async () => { release(); });
  expect(play).toHaveBeenCalledTimes(click === true ? 0 : 1);
  expect(api.cancelJob).not.toHaveBeenCalled();
  expect(stop!.isConnected).toBe(false);
  await view.unmount();
});

it.each(["local", "cloud", "stop"])("waits for a job-triggered document refresh before submitting: %s", async mode => {
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  const ask = vi.spyOn(consent, "askCloud").mockResolvedValue(false);
  const synth = vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run", queued: 1 });
  let release!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", job: true, job_id: "run" } }));
  });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  expect(model.jobError).toBeNull();
  expect(synth).not.toHaveBeenCalled();
  if (mode === "stop") await act(async () => { await model.stopSynth(); });
  const refreshed = structuredClone(book);
  if (mode === "cloud") refreshed.settings.engine = "google";
  await act(async () => { release(Response.json(refreshed, { headers: { "x-project-rev": "2" } })); });
  expect(model.jobError).toBeNull();
  expect(synth).toHaveBeenCalledTimes(mode === "local" ? 1 : 0);
  expect(ask).toHaveBeenCalledTimes(mode === "cloud" ? 1 : 0);
  await view.unmount();
});

it.each([false, true])("requests fresh consent when the engine changes during consent: allow=%s", async allow => {
  const view = await mount(editor("p"));
  let acceptFirst!: (answer: boolean) => void;
  let answerSecond!: (answer: boolean) => void;
  const ask = vi.spyOn(consent, "askCloud")
    .mockReturnValueOnce(new Promise(resolve => { acceptFirst = resolve; }))
    .mockReturnValueOnce(new Promise(resolve => { answerSecond = resolve; }));
  const synth = vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  await act(async () => {
    model.edit(p => { p.settings.engine = "google"; return p; });
    void model.runSynth({ ids: ["a"] });
  });
  expect(ask).toHaveBeenNthCalledWith(1, "speech", "Gemini");
  await act(async () => {
    model.edit(p => { p.settings.engine = "openrouter"; return p; });
    acceptFirst(true);
  });
  expect(ask).toHaveBeenNthCalledWith(2, "speech", "OpenRouter");
  expect(synth).not.toHaveBeenCalled();
  const saved = structuredClone(book);
  saved.settings.engine = "openrouter";
  saved.settings.autoplay = true;
  vi.mocked(fetch).mockResolvedValueOnce(Response.json(saved, { headers: { "x-project-rev": "2" } }));
  await act(async () => { answerSecond(allow); });
  expect(model.jobError).toBeNull();
  expect(model.project?.settings.engine).toBe("openrouter");
  expect(ask).toHaveBeenCalledTimes(2);
  expect(synth).toHaveBeenCalledTimes(allow ? 1 : 0);
  await view.unmount();
});

it.each(["decline", "allow", "cloud to local"])("checks the engine merged during flush: %s", async mode => {
  const allow = mode !== "decline";
  if (mode === "cloud to local") {
    const initial = structuredClone(book);
    initial.settings.engine = "google";
    initial.settings.autoplay = true;
    vi.mocked(fetch).mockImplementation(async () => Response.json(initial, { headers: { "x-project-rev": "1" } }));
  }
  const view = await mount(editor("p"));
  const ask = vi.spyOn(consent, "askCloud").mockResolvedValue(allow);
  const synth = vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  const remote = structuredClone(book);
  if (mode !== "cloud to local") remote.settings.engine = "google";
  remote.settings.autoplay = true;
  vi.mocked(fetch).mockResolvedValueOnce(Response.json({ error: "project_changed" }, { status: 409 }))
    .mockResolvedValueOnce(Response.json(remote, { headers: { "x-project-rev": "2" } }))
    .mockResolvedValueOnce(Response.json({ ...remote, name: "Edited" }, { headers: { "x-project-rev": "3" } }));
  await act(async () => {
    model.edit(p => { p.name = "Edited"; return p; });
    void model.runSynth({ force: true });
  });
  expect(model.jobError).toBeNull();
  expect(model.project?.settings.engine).toBe(remote.settings.engine);
  expect(ask).toHaveBeenCalledOnce();
  expect(ask).toHaveBeenCalledWith("speech", "Gemini");
  expect(synth).toHaveBeenCalledTimes(allow ? 1 : 0);
  await view.unmount();
});

it("uses the validated document at serialized POST dispatch for autoplay", async () => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementationOnce(async () => {
    await pending;
    return { job_id: "first" };
  }).mockResolvedValue({ job_id: "second" });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { void model.runSynth({}); });
  const refreshed = structuredClone(book);
  refreshed.status!.a.state = "stale";
  refreshed.status!.b.state = "ready";
  vi.mocked(fetch).mockResolvedValueOnce(Response.json(refreshed, { headers: { "x-project-rev": "2" } }));
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", job: true } }));
  });
  await act(async () => { release(); });
  const job = model.job;
  await view.unmount();
  expect(job?.id).toBe("second");
  expect(job?.candidates?.has("a")).toBe(true);
  expect(job?.candidates?.has("b")).toBe(false);
});

it.each(["consent", "playback"])("preserves request-time intent but rechecks %s after serialization", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  const ask = vi.spyOn(consent, "askCloud").mockResolvedValue(false);
  vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  vi.spyOn(speechApi, "synth").mockImplementationOnce(async () => {
    await pending;
    return { job_id: "first" };
  }).mockResolvedValue({ job_id: "second" });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => {
    if (mode === "consent") model.edit(p => { p.settings.engine = "google"; return p; });
    else model.stopAudio();
  });
  await act(async () => { release(); });
  if (mode === "consent") {
    expect(ask).toHaveBeenCalledWith("speech", "Gemini");
    expect(speechApi.synth).toHaveBeenCalledOnce();
  } else {
    expect(speechApi.synth).toHaveBeenCalledTimes(2);
    await act(async () => { streams[1].send({ type: "done" }); });
    expect(speechApi.peek).not.toHaveBeenCalled();
  }
  await view.unmount();
});

it("coalesces service reconnects while the initial job list is pending", async () => {
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.mocked(api.jobs).mockImplementation(async () => {
    await pending;
    return { jobs: [running], project_job: null };
  });
  const view = await mount(editor("p"));
  const requests = vi.mocked(api.jobs).mock.calls.length;
  for (let i = 0; i < 3; i++) await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } }));
  });
  expect(api.jobs).toHaveBeenCalledTimes(requests);
  await act(async () => { release(); });
  expect(model.job?.id).toBe("run");
  await view.unmount();
});

it("coalesces repeated notices during initial discovery", async () => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.mocked(api.jobs).mockClear().mockImplementationOnce(async () => {
    await pending;
    return { jobs: [running], project_job: null };
  });
  for (let i = 0; i < 4; i++) await act(async () => { notice("run"); });
  expect(api.jobs).toHaveBeenCalledOnce();
  await act(async () => { release(); });
  expect(model.job?.id).toBe("run");
  await view.unmount();
});

it("rechecks the announced owner after a rejected submission during peek", async () => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await pending; return book; });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "local" }).mockRejectedValueOnce(new Error("rejected"));
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  vi.mocked(api.jobs).mockReturnValueOnce(new Promise(() => undefined)).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { notice("run"); });
  await act(async () => { await model.runSynth({ ids: ["b"] }); });
  expect(model.job?.id).toBe("run");
  await act(async () => { await model.stopSynth(); release(); });
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  await view.unmount();
});

it("discovers the queued POST owner before the obsolete peek returns", async () => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await pending; return book; });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "local" }).mockResolvedValue({ job_id: "run", queued: 1 });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  vi.mocked(api.jobs).mockReturnValueOnce(new Promise(() => undefined)).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { notice("run"); });
  const item = { n: 1, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  vi.mocked(speechApi.queue).mockResolvedValue({ queue: [item] });
  await act(async () => { await model.runSynth({ ids: ["b"] }); });
  expect(model.job?.id).toBe("run");
  expect(model.synthQueue).toEqual([item]);
  await act(async () => { await model.stopSynth(); release(); });
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  await view.unmount();
});

it("retires queue and Stop before a slow autoplay peek resolves", async () => {
  const view = await mount(editor("p"));
  const item = { n: 1, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  vi.mocked(speechApi.queue).mockResolvedValue({ queue: [item] });
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let resolve!: () => void;
  const pending = new Promise<void>(done => { resolve = done; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await pending; return book; });
  await act(async () => { void model.runSynth({ force: true }); });
  expect(model.synthQueue).toEqual([item]);
  const stop = model.stopSynth;
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  expect(model.job).toBeNull();
  expect(model.synthQueue).toEqual([]);
  await act(async () => { await stop(); resolve(); });
  expect(api.cancelJob).not.toHaveBeenCalled();
  await view.unmount();
});

it.each(["delete", "refresh"])("keeps the edited selection when synthesis ends during %s", async when => {
  const item = { n: 1, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [item] });
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(done => { release = done; });
  vi.spyOn(speechApi, "unqueue").mockImplementation(async () => {
    if (when === "delete") await pending;
    return { removed: 1 };
  });
  vi.mocked(speechApi.queue).mockImplementation(async () => { await pending; return { queue: [item] }; });
  await act(async () => { void model.editQueued(item); });
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { release(); });
  expect(model.selected).toEqual(["b"]);
  expect(model.synthQueue).toEqual([]);
  await view.unmount();
});

it("clears old queue controls before the replacement queue answers", async () => {
  const view = await mount(editor("p"));
  const item = { n: 1, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [item] }).mockRejectedValue(new Error("offline"));
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "local" }).mockResolvedValue({ job_id: "run" });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  expect(model.synthQueue).toEqual([item]);
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  expect(model.job?.id).toBe("run");
  expect(model.synthQueue).toEqual([]);
  await view.unmount();
});

it.each(["single", "clear", "edit", "delete"])("retires confirmed %s removals even if refresh fails", async mode => {
  const item = { n: 1, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  const other = { ...item, n: 2 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [item, other] });
  const view = await mount(editor("p"));
  let release!: () => void;
  const delayed = new Promise<void>(done => { release = done; });
  vi.mocked(speechApi.queue).mockImplementationOnce(async () => {
    await delayed;
    return { queue: [item, other] };
  }).mockRejectedValue(new Error("refresh failed"));
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  const remaining = mode === "clear" ? [] : [other];
  await act(async () => {
    if (mode === "delete" || mode === "edit") {
      vi.mocked(fetch).mockResolvedValueOnce(Response.json({ removed: 1 }));
      if (mode === "edit") await model.editQueued(item);
      else await speechApi.unqueue("p", item.n);
    } else model.setQueueList(remaining);
  });
  expect(model.synthQueue).toEqual(remaining);
  await act(async () => { release(); });
  expect(model.synthQueue).toEqual(remaining);
  if (mode === "edit") expect(model.selected).toEqual(["b"]);
  await view.unmount();
});

it.each(["delete", "view"])("discards unseen scopes from a pre-clear read via %s", async mode => {
  const item = { n: 1, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  const unseen = { ...item, n: 2 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  let release!: () => void;
  const blocked = new Promise<void>(resolve => { release = resolve; });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [item] }).mockImplementationOnce(async () => {
    await blocked;
    return { queue: [item, unseen] };
  }).mockRejectedValue(new Error("refresh failed"));
  const view = await mount(editor("p"));
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  expect(speechApi.queue).toHaveBeenCalledTimes(2);
  await act(async () => {
    if (mode === "delete") {
      vi.mocked(fetch).mockResolvedValueOnce(Response.json({ removed: 2 }));
      await speechApi.unqueue("p");
    } else model.setQueueList([]);
  });
  expect(model.synthQueue).toEqual([]);
  await act(async () => { release(); await vi.advanceTimersByTimeAsync(2000); });
  expect(model.synthQueue).toEqual([]);
  expect(model.jobError).toContain("refresh failed");
  await view.unmount();
});

it.each(["before", "after", "identical before", "identical after"])("preserves external work when the poll resolves %s clear acknowledgement", async when => {
  const old = { n: 1, added: 1, scope: { ids: ["a"], from: null, force: false, seed: null } };
  const next = when.startsWith("identical") ? structuredClone(old) : { ...old, added: 2, scope: { ...old.scope, ids: ["b"] } };
  let resolvePoll!: () => void;
  const poll = new Promise<void>(resolve => { resolvePoll = resolve; });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [old] }).mockImplementationOnce(async () => {
    await poll;
    return { queue: [next] };
  })
    .mockRejectedValue(new Error("refresh failed"));
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  let release!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
  const removed = model.setQueueList;
  const clearing = speechApi.unqueue("p");
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  if (when.endsWith("before")) {
    await act(async () => { resolvePoll(); });
    expect(model.synthQueue).toEqual([next]);
  }
  await act(async () => { release(Response.json({ removed: 1 })); await clearing; removed([]); });
  if (when.endsWith("after")) await act(async () => { resolvePoll(); });
  expect(model.synthQueue).toEqual([next]);
  await view.unmount();
});

it("defers a real queue GET until a pending clear is acknowledged", async () => {
  const item = { n: 1, added: 1, scope: { ids: ["a"], from: null, force: false, seed: null } };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [item] });
  const view = await mount(editor("p"));
  vi.mocked(speechApi.queue).mockRestore();
  let release!: (response: Response) => void;
  vi.mocked(fetch).mockClear().mockReturnValueOnce(new Promise(resolve => { release = resolve; }))
    .mockResolvedValueOnce(Response.json({ queue: [item] }));
  const clear = speechApi.unqueue("p");
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  expect(fetch).toHaveBeenCalledTimes(1);
  await act(async () => { release(Response.json({ removed: 1 })); await clear; });
  expect(fetch).toHaveBeenCalledTimes(2);
  expect(model.synthQueue).toEqual([item]);
  await view.unmount();
});

it.each(["before", "after"])("filters an overlapping poll delivered %s DELETE acknowledgement", async when => {
  const old = { n: 1, added: 1, scope: { ids: ["a"], from: null, force: false, seed: null } };
  const other = { ...old, n: 2 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [old] });
  const view = await mount(editor("p"));
  let release!: (response: Response) => void;
  let finish!: () => void;
  const poll = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
  vi.mocked(speechApi.queue).mockImplementationOnce(async () => {
    await poll;
    return { queue: [old, other] };
  }).mockRejectedValue(new Error("refresh failed"));
  const deletion = speechApi.unqueue("p", 1);
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  if (when === "before") await act(async () => { finish(); });
  await act(async () => { release(Response.json({ removed: 1 })); await deletion; });
  if (when === "after") await act(async () => { finish(); });
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  expect(model.synthQueue).toEqual([other]);
  await view.unmount();
});

it.each(["before", "after"])("retires a reused number when a pre-delete read finishes %s acknowledgement", async when => {
  const old = { n: 1, added: 1, scope: { ids: ["a"], from: null, force: false, seed: null } };
  const replacement = { ...old, added: 2, scope: { ...old.scope, ids: ["b"] } };
  const other = { ...old, n: 2 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [old, other] });
  const view = await mount(editor("p"));
  vi.mocked(speechApi.queue).mockRestore();
  let read!: (response: Response) => void;
  let remove!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { read = resolve; }))
    .mockReturnValueOnce(new Promise(resolve => { remove = resolve; }))
    .mockRejectedValue(new Error("refresh failed"));
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  const deletion = speechApi.unqueue("p", 1);
  const publish = () => act(async () => { read(Response.json({ queue: [replacement, other] })); });
  if (when === "before") {
    await publish();
    expect(model.synthQueue).toEqual([replacement, other]);
  }
  await act(async () => { remove(Response.json({ removed: 1 })); await deletion; });
  if (when === "after") await publish();
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  expect(model.synthQueue).toEqual([other]);
  await view.unmount();
});

it("waits for both DELETE routes only in the affected project", async () => {
  vi.mocked(speechApi.queue).mockRestore();
  let releaseItem!: (response: Response) => void;
  let releaseClear!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { releaseItem = resolve; }))
    .mockReturnValueOnce(new Promise(resolve => { releaseClear = resolve; }))
    .mockImplementation(async () => Response.json({ queue: [] }));
  const item = speechApi.unqueue("p", 1);
  const clear = speechApi.unqueue("p");
  const waiting = speechApi.queue("p");
  await speechApi.queue("other");
  expect(fetch).toHaveBeenCalledTimes(3);
  releaseClear(Response.json({ removed: 1 }));
  await clear;
  expect(fetch).toHaveBeenCalledTimes(3);
  releaseItem(Response.json({ removed: 1 }));
  await Promise.all([item, waiting]);
  expect(fetch).toHaveBeenCalledTimes(4);
});

it.each(["submit", "identical", "reject", "unmount", "pre-read"])("single DELETE barrier: %s", async mode => {
  const old = { n: 1, added: 1, scope: { ids: ["a"], from: null, force: false, seed: null } };
  const submitted = { ...old, n: 2 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [old] });
  const view = await mount(editor("p"));
  vi.mocked(speechApi.queue).mockRestore();
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run", queued: 2 });
  let release!: (response: Response) => void;
  let resolveRead!: (response: Response) => void;
  const deletion = new Promise<Response>(resolve => { release = resolve; });
  const early = new Promise<Response>(resolve => { resolveRead = resolve; });
  let settled = false;
  const reads: boolean[] = [];
  vi.mocked(fetch).mockImplementation(async (_, init) => {
    if (init?.method === "DELETE") return deletion;
    reads.push(settled);
    if (mode === "pre-read" && !settled) return early;
    if (reads.length > 1) throw new Error("refresh failed");
    return Response.json({ queue: mode === "submit" ? (settled ? [submitted] : [old, submitted]) : [old] });
  });
  const poll = () => act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  if (mode === "pre-read") await poll();
  const removing = speechApi.unqueue("p", 1);
  if (mode === "submit") await act(async () => { await model.runSynth({ ids: ["b"] }); });
  else if (mode !== "pre-read") await poll();
  if (mode === "unmount") await view.unmount();
  await act(async () => {
    settled = true;
    release(Response.json({ removed: 1 }, { status: mode === "reject" ? 409 : 200 }));
    if (mode === "reject") await expect(removing).rejects.toThrow();
    else await removing;
    resolveRead(Response.json({ queue: [old] }));
  });
  if (mode !== "unmount") {
    await poll();
    expect(model.synthQueue).toEqual(mode === "submit" ? [submitted] : mode === "pre-read" ? [] : [old]);
    await view.unmount();
  }
  expect(reads).toEqual(mode === "unmount" ? [] : [mode !== "pre-read", true]);
});

it.each(["before", "after"])("orders post-delete GET started %s concurrent submission", async when => {
  const old = { n: 1, added: 1, scope: { ids: ["a"], from: null, force: false, seed: null } };
  const submitted = { ...old, n: 2 };
  const external = { ...old, n: 3 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [old] });
  const view = await mount(editor("p"));
  const publish = model.setQueueList;
  vi.mocked(speechApi.queue).mockRestore();
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run", queued: 2 });
  let release!: (response: Response) => void;
  const delayed = new Promise<Response>(resolve => { release = resolve; });
  const full = [submitted, external];
  vi.mocked(fetch).mockReturnValueOnce(when === "after" ? delayed : Promise.resolve(Response.json({ removed: 1 })))
    .mockReturnValueOnce(when === "before" ? delayed : Promise.resolve(Response.json({ queue: [old, submitted] })))
    .mockResolvedValueOnce(Response.json({ queue: when === "before" ? [submitted] : full }))
    .mockRejectedValue(new Error("refresh failed"));
  let deletion!: Promise<void>;
  await act(async () => {
    deletion = speechApi.unqueue("p", 1).then(() => speechApi.queue("p")).then(response => publish(response.queue));
  });
  await act(async () => { await model.runSynth({ ids: ["b"] }); });
  await act(async () => {
    release(Response.json(when === "before" ? { queue: [external] } : { removed: 1 }));
    await deletion;
  });
  expect(model.synthQueue).toEqual(when === "before" ? [submitted] : full);
  await view.unmount();
});

it.each([true, false])("uses the complete post-delete GET unless superseded: newer=%s", async newer => {
  const old = { n: 1, added: 1, scope: { ids: ["a"], from: null, force: false, seed: null } };
  const external = { ...old, n: 2 };
  const next = { ...old, n: 3 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [old] });
  const view = await mount(editor("p"));
  const publish = model.setQueueList;
  vi.mocked(speechApi.queue).mockRestore();
  vi.mocked(fetch).mockResolvedValueOnce(Response.json({ removed: 1 }))
    .mockResolvedValueOnce(Response.json({ queue: [external] }))
    .mockResolvedValueOnce(Response.json({ queue: [external, next] }))
    .mockRejectedValue(new Error("refresh failed"));
  await act(async () => { await speechApi.unqueue("p", 1); });
  const response = await speechApi.queue("p");
  if (newer) await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  const calls = vi.mocked(fetch).mock.calls.length;
  await act(async () => { publish(response.queue); });
  expect(model.synthQueue).toEqual(newer ? [external, next] : [external]);
  expect(fetch).toHaveBeenCalledTimes(calls);
  await view.unmount();
});

it("does not remove a newly submitted scope that reused the same queue number", async () => {
  const old = { n: 1, added: 1, scope: { ids: ["a"], from: null, force: false, seed: null } };
  const next = { ...old, added: 2, scope: { ...old.scope, ids: ["b"] } };
  vi.mocked(speechApi.queue).mockResolvedValueOnce({ queue: [old] }).mockResolvedValueOnce({ queue: [next] })
    .mockRejectedValue(new Error("refresh failed"));
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  const removed = model.setQueueList;
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run", queued: 1 });
  await act(async () => { await model.runSynth({ ids: ["b"] }); });
  await act(async () => { removed([]); });
  expect(model.synthQueue).toEqual([next]);
  await view.unmount();
});

it.each(["before", "after"])("orders removal invalidation %s submission refresh completion", async when => {
  const view = await mount(editor("p"));
  const item = { n: 2, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" }).mockResolvedValue({ job_id: "run", queued: 2 });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  const removed = model.setQueueList;
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(speechApi.queue).mockImplementationOnce(async () => {
    await pending;
    return { queue: [item] };
  }).mockResolvedValue({ queue: [item] });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  if (when === "before") {
    await act(async () => { removed([]); });
    expect(speechApi.queue).toHaveBeenCalledTimes(2);
  }
  await act(async () => { finish(); });
  expect(model.synthQueue).toEqual([item]);
  if (when === "after") await act(async () => { removed([]); });
  expect(model.synthQueue).toEqual([item]);
  expect(speechApi.queue).toHaveBeenCalledTimes(3);
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { removed([item]); });
  expect(speechApi.queue).toHaveBeenCalledTimes(3);
  expect(model.synthQueue).toEqual([]);
  await view.unmount();
});

it("keeps the submitted scope ahead of an older queue tick", async () => {
  const view = await mount(editor("p"));
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  const item = { n: 1, added: 1, scope: { ids: ["b"], from: null, force: false, seed: null } };
  vi.mocked(speechApi.queue).mockImplementationOnce(async () => {
    await pending;
    return { queue: [] };
  }).mockResolvedValue({ queue: [item] });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" }).mockResolvedValue({ job_id: "run", queued: 1 });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { await model.runSynth({ ids: ["b"] }); });
  expect(model.synthQueue).toEqual([item]);
  await act(async () => { finish(); });
  expect(model.synthQueue).toEqual([item]);
  await view.unmount();
});

it("preserves two submissions during a slow POST", async () => {
  const view = await mount(editor("p"));
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementationOnce(async () => {
    await pending;
    return { job_id: "run" };
  }).mockResolvedValue({ job_id: "run", queued: 1 });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  await act(async () => { finish(); });
  expect(vi.mocked(speechApi.synth).mock.calls.map(([, scope]) => scope.ids)).toEqual([["a"], ["b"]]);
  expect(model.job?.ids).toEqual(["a"]);
  expect(streams).toHaveLength(1);
  await view.unmount();
});

it("discovers a POST accepted after Stop and the old terminal", async () => {
  const view = await mount(editor("p"));
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "local" }).mockImplementationOnce(async () => {
    await pending;
    return { job_id: "run" };
  });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  await act(async () => { await model.stopSynth(); streams[0].send({ type: "cancelled" }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { finish(); });
  expect(model.job?.id).toBe("run");
  expect(streams).toHaveLength(2);
  expect(useStore.getState().progress).toMatchObject({ pct: 50, job: { id: "run" } });
  await act(async () => { await model.stopSynth(); });
  expect(api.cancelJob).toHaveBeenLastCalledWith("run");
  expect(speechApi.synth).toHaveBeenCalledTimes(2);
  await view.unmount();
});

it("invalidates waiting submissions on Stop", async () => {
  const view = await mount(editor("p"));
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" }).mockImplementationOnce(async () => {
    await pending;
    return { job_id: "run", queued: 1 };
  }).mockResolvedValue({ job_id: "unexpected" });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  await act(async () => { void model.runSynth({ ids: ["old"] }); });
  await act(async () => { await model.stopSynth(); streams[0].send({ type: "cancelled" }); });
  await act(async () => { finish(); });
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  expect(speechApi.synth).toHaveBeenCalledTimes(2);
  expect(model.job).toBeNull();
  await view.unmount();
});

it.each(["error", "done"] as const)("delivers offline %s before adopting the replacement", async status => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth({ force: true }); });
  streams[0].send({ type: "running" });
  vi.mocked(fetch).mockRejectedValue(new Error("offline"));
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running, { ...running, id: "local", status, error: "synthesis failed" }], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(model.job?.id).toBe("run");
  expect(streams).toHaveLength(2);
  expect(streams[1].url).toContain("/jobs/run/events");
  expect(speechApi.peek).not.toHaveBeenCalled();
  expect(useStore.getState().activities.filter(a => a.kind === status)).toHaveLength(1);
  expect(playSfx).toHaveBeenCalledExactlyOnceWith(status === "error" ? "error" : "success");
  await view.unmount();
});

it("journals queued Stop once without disturbing a running transfer", async () => {
  const { setProgress } = useStore.getState();
  setProgress("transfer", "start", 0);
  vi.setSystemTime(110000);
  setProgress("transfer", "half", 50);
  const foreground = useStore.getState().progress;
  expect(foreground.eta).toBe(10);
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...queued, stage: null, msg: null, pct: null, started_at: null }], project_job: null });
  const host = await mount(<BridgeHost />);
  const view = await mount(editor("p"));
  await act(async () => { notice("wait"); await model.stopSynth(); });
  expect(api.cancelJob).toHaveBeenCalledWith("wait");
  await act(async () => { streams[0].send({ type: "cancelled" }); });
  expect(model.job).toBeNull();
  expect(useStore.getState().progress).toBe(foreground);
  expect(useStore.getState().activities.filter(a => a.kind === "done")).toHaveLength(1);
  expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "done")).toHaveLength(1);
  expect(playSfx).not.toHaveBeenCalled();
  await view.unmount();
  await host.unmount();
});

it.each(["reject", "timeout"])("isolates retired discovery %s from its successor", async failure => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "local" }).mockResolvedValueOnce({ job_id: "run" });
  await act(async () => { void model.runSynth({ force: true }); });
  streams[0].send({ type: "running" });
  if (failure === "reject") vi.mocked(api.jobs).mockRejectedValueOnce(new Error("retired discovery"));
  else vi.mocked(api.jobs).mockReturnValueOnce(new Promise(() => undefined));
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  streams[1].send({ type: "progress", stage: "voice", pct: 30 });
  if (failure === "timeout") await act(async () => { await vi.advanceTimersByTimeAsync(5001); });
  expect(model.jobError).toBeNull();
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(model.job?.id).toBe("run");
  expect(model.jobError).toBeNull();
  expect(useStore.getState().activities.filter(a => a.kind === "done")).toHaveLength(1);
  await view.unmount();
});

it.each(["snapshot", "late SSE"])("keeps the previous local result via %s", async source => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "local" }).mockResolvedValueOnce({ job_id: "run" });
  vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth({ force: true }); });
  const old = streams[0].onmessage;
  old({ data: '{"type":"running"}' });
  const failed: JobSnapshot = { ...running, id: "local", status: "error", error: "failed" };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: source === "snapshot" ? [running, failed] : [running], project_job: null });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  expect(model.job?.id).toBe("run");
  expect(streams).toHaveLength(2);
  streams[1].send({ type: "progress", stage: "voice", pct: 30 });
  if (source === "late SSE") await act(async () => { old({ data: '{"type":"error","error":"failed"}' }); });
  expect(useStore.getState().activities.filter(a => a.kind === "error")).toHaveLength(1);
  expect(useStore.getState().progress).toMatchObject({ job: { id: "run" }, pct: 30 });
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("error");
  expect(speechApi.peek).not.toHaveBeenCalled();
  await view.unmount();
});

it.each(["done", "cancelled"] as const)("accepts bridge %s during recovery", async status => {
  const host = await mount(<BridgeHost />);
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  await act(async () => { void model.runSynth({ from: "b" }); });
  streams[0].send({ type: "running" });
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementation(async () => {
    await pending;
    return { jobs: [{ ...running, status }], project_job: null };
  });
  vi.mocked(fetch).mockRejectedValue(new Error("offline"));
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  await act(async () => { notice("run"); });
  await act(async () => { streams[1].send({ type: status }); });
  expect(model.job).toBeNull();
  await act(async () => { finish(); });
  expect(model.jobError).toBeNull();
  expect(model.job).toBeNull();
  expect(streams).toHaveLength(2);
  expect(useStore.getState().activities.filter(a => a.kind === "done")).toHaveLength(1);
  await view.unmount();
  await host.unmount();
});

it("ends recovery on bridge failure even while discovery stays offline", async () => {
  const host = await mount(<BridgeHost />);
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  vi.mocked(api.jobs).mockRejectedValue(new Error("offline"));
  vi.mocked(fetch).mockRejectedValue(new Error("offline"));
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(model.job?.id).toBe("run");
  await act(async () => { notice("run"); });
  await act(async () => { streams[1].send({ type: "error", error: "synthesis failed" }); });
  expect(model.job).toBeNull();
  expect(model.jobError).toContain("synthesis failed");
  const ticks = vi.mocked(speechApi.queue).mock.calls.length;
  await act(async () => { await vi.advanceTimersByTimeAsync(6000); });
  expect(speechApi.queue).toHaveBeenCalledTimes(ticks);
  expect(useStore.getState().activities.filter(a => a.kind === "error")).toHaveLength(1);
  await view.unmount();
  await host.unmount();
});

it("delivers the previous live terminal before replacing its stream", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running, { ...running, id: "local", status: "error", error: "failed" }], project_job: null });
  await act(async () => { notice("run"); });
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(model.job?.id).toBe("run");
  expect(streams).toHaveLength(2);
  expect(useStore.getState().activities.filter(a => a.kind === "error")).toHaveLength(1);
  await view.unmount();
});

it.each(["constructor", "malformed"])("backs off after a %s failure", async mode => {
  let attempts = 0;
  vi.stubGlobal("EventSource", class extends Stream {
    constructor(url: string) {
      attempts++;
      if (mode === "constructor" && attempts <= 2) throw new Error("stream unavailable");
      super(url);
    }
  });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  if (mode === "malformed") await act(async () => { streams[0].onmessage({ data: "{" }); });
  expect(attempts).toBe(1);
  expect(model.jobError).toBeTruthy();
  await act(async () => { await vi.advanceTimersByTimeAsync(4999); });
  expect(attempts).toBe(1);
  await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  expect(attempts).toBe(2);
  if (mode === "malformed") await act(async () => { streams[1].onmessage({ data: "null" }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(attempts).toBe(3);
  expect(model.job?.id).toBe("run");
  expect(model.jobError).toBeNull();
  expect(playSfx).not.toHaveBeenCalled();
  expect(useStore.getState().activities.filter(a => a.kind === "error")).toHaveLength(0);
  await view.unmount();
});

it("seeds raw replay on editor-first discovery", async () => {
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  streams[0].send({ type: "progress", stage: "speech_block_done", block: "a", ignored: null });
  const listener = vi.fn();
  const controller = new AbortController();
  const result = api.watchJob("run", listener, controller.signal);
  controller.abort();
  await expect(result).rejects.toMatchObject({ name: "AbortError" });
  expect(listener).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ stage: "voice", pct: 50 }));
  expect(streams).toHaveLength(1);
  await view.unmount();
});

it("cancels a pending observer retry on unmount", async () => {
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  await act(async () => { streams[0].onmessage({ data: "{}" }); });
  const reads = vi.mocked(api.jobs).mock.calls.length;
  await view.unmount();
  await vi.advanceTimersByTimeAsync(10000);
  expect(api.jobs).toHaveBeenCalledTimes(reads);
  expect(streams).toHaveLength(1);
  expect(streams[0].close).toHaveBeenCalledOnce();
});

it("switches before the old terminal without autoplay", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth({ force: true }); });
  const late = streams[0].onmessage;
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { notice("run"); });
  expect(model.job?.id).toBe("run");
  await act(async () => { late({ data: '{"type":"done"}' }); });
  expect(speechApi.peek).not.toHaveBeenCalled();
  await view.unmount();
});

it("retries discovery and resumes the same autoplay continuation", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  vi.spyOn(speechApi, "peek").mockRejectedValue(new Error("controlled peek"));
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(fetch).mockRejectedValue(new Error("offline"));
  vi.mocked(api.jobs).mockRejectedValueOnce(new Error("offline")).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(streams).toHaveLength(1);
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(streams).toHaveLength(2);
  expect(model.jobError).toBeNull();
  await act(async () => { streams[1].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
  expect(useStore.getState().activities.filter(a => a.kind !== "work").map(a => a.kind)).toEqual(["done"]);
  await view.unmount();
});

it("recovers after three failed polls", async () => {
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  vi.mocked(fetch).mockRejectedValue(new Error("offline"));
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(streams).toHaveLength(2);
  expect(model.job?.id).toBe("run");
  expect(useStore.getState().progress).toMatchObject({ pct: 50, since: 90000 });
  await act(async () => { await model.stopSynth(); });
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  await view.unmount();
});

it.each([false, true])("orders discovery against bridge progress: newer SSE %s", async newer => {
  const host = await mount(<BridgeHost />);
  await act(async () => { notice("run"); });
  streams[0].send({ type: "progress", stage: "voice", pct: 30 });
  let poll!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { poll = resolve; }));
  streams[0].onerror();
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementation(async () => {
    await pending;
    return { jobs: [{ ...running, pct: 60 }], project_job: null };
  });
  const view = await mount(editor("p"));
  if (newer) streams[0].send({ type: "progress", stage: "speech_qc", msg: "checking" });
  await act(async () => { finish(); });
  await act(async () => {
    poll(Response.json({ ...running, pct: 35 }));
    await vi.advanceTimersByTimeAsync(0);
  });
  expect(useStore.getState().progress).toMatchObject(newer
    ? { stage: "speech_qc", pct: null } : { stage: "voice", pct: 60 });
  const replay = vi.fn();
  const controller = new AbortController();
  const listener = api.watchJob("run", replay, controller.signal);
  controller.abort();
  await expect(listener).rejects.toMatchObject({ name: "AbortError" });
  expect(replay.mock.calls[0][0]).toMatchObject(newer ? { stage: "speech_qc" } : { stage: "voice", pct: 60 });
  expect(streams).toHaveLength(1);
  await view.unmount();
  await host.unmount();
});

it.each(["same", "stage", "pass"])("merges only the original clock after newer SSE: %s", async mode => {
  const host = await mount(<BridgeHost />);
  await act(async () => { notice("run"); });
  streams[0].send({ type: "progress", stage: "voice", pct: 30 });
  const events = vi.fn();
  const raw = api.watchJob("run", events);
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementation(async () => {
    await pending;
    return { jobs: [running], project_job: null };
  });
  const view = await mount(editor("p"));
  if (mode === "pass") streams[0].send({ type: "progress", stage: "voice", pct: 0 });
  const stage = mode === "stage" ? "speech_qc" : "voice";
  streams[0].send({ type: "progress", stage, pct: 80, msg: "live" });
  const delivered = events.mock.calls.length;
  await act(async () => { finish(); });
  const progress = useStore.getState().progress;
  expect(events).toHaveBeenCalledTimes(delivered);
  await act(async () => { streams[0].send({ type: "done" }); await raw; });
  await view.unmount();
  await host.unmount();
  expect(progress).toMatchObject({ stage, msg: "live", pct: 80,
    since: mode === "same" ? 90000 : 100000, eta: mode === "same" ? 3 : null });
});

it("restores shared replay after a download clears the foreground", async () => {
  const host = await mount(<BridgeHost />);
  await act(async () => { notice("run"); });
  streams[0].send({ type: "progress", stage: "voice", pct: 50, msg: "half", started_at: 90000 });
  const state = useStore.getState();
  state.setProgress("", "download", 40);
  state.setProgress("", "", null);
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  const view = await mount(editor("p"));
  const restored = useStore.getState().progress;
  await view.unmount();
  await host.unmount();
  expect(restored).toMatchObject({ job: { id: "run" }, stage: "voice", pct: 50, since: 90000, eta: 10 });
  expect(vi.mocked(journalApi.write).mock.calls.filter(([, msg]) => msg === "half")).toHaveLength(1);
  expect(streams).toHaveLength(1);
});

it("retains server timing from discovery before the first named stage", async () => {
  const host = await mount(<BridgeHost />);
  await act(async () => { notice("run"); });
  streams[0].send({ type: "running" });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, stage: null, pct: null, msg: null }], project_job: null });
  const view = await mount(editor("p"));
  streams[0].send({ type: "progress", stage: "speech_synth", pct: 50 });
  const restored = useStore.getState().progress;
  await view.unmount();
  await host.unmount();
  expect(restored).toMatchObject({ stage: "speech_synth", since: 90000, pct: 50, eta: 10 });
});

it("orders an older completed poll before pending discovery", async () => {
  const host = await mount(<BridgeHost />);
  await act(async () => { notice("run"); });
  streams[0].send({ type: "progress", stage: "voice", pct: 30 });
  let poll!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { poll = resolve; }));
  streams[0].onerror();
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementation(async () => {
    await pending;
    return { jobs: [{ ...running, stage: "speech_qc", pct: 10 }], project_job: null };
  });
  const view = await mount(editor("p"));
  await act(async () => { poll(Response.json({ ...running, pct: 35 })); await vi.advanceTimersByTimeAsync(0); });
  expect(useStore.getState().progress.pct).toBe(35);
  await act(async () => { finish(); });
  expect(useStore.getState().progress).toMatchObject({ stage: "speech_qc", pct: 10 });
  await view.unmount();
  await host.unmount();
});

it.each(["done", "queued"] as const)("hands off pending autoplay to a %s snapshot before successor SSE", async status => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let read!: () => void;
  const pending = new Promise<void>(resolve => { read = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await pending; throw new Error("obsolete peek"); });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [
    { ...running, status, created_at: 99000, started_at: status === "queued" ? null : 99500 },
    { ...running, id: "local", status: "done", created_at: 89000 },
  ], project_job: null });
  await act(async () => { notice("run"); });
  if (status === "queued") {
    expect(model.job?.id).toBe("run");
    await act(async () => { await model.stopSynth(); });
    expect(api.cancelJob).toHaveBeenCalledWith("run");
  }
  await act(async () => { read(); });
  expect(model.jobError).toBeNull();
  if (status === "queued") expect(model.job?.id).toBe("run");
  await view.unmount();
});

it("rediscovers a successor on service reconnect with a healthy old stream", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth({ force: true }); });
  const local = model.job;
  const reconnect = () => window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } }));
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, id: "local" }], project_job: null });
  await act(async () => { reconnect(); });
  expect(model.job).toBe(local);
  expect(streams).toHaveLength(1);
  expect(useStore.getState().progress.pct).toBe(50);
  vi.mocked(api.jobs).mockResolvedValueOnce({ jobs: [running, { ...running, id: "local", status: "done" }], project_job: null });
  await act(async () => { reconnect(); });
  expect(model.job?.id).toBe("run");
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(streams).toHaveLength(2);
  expect(speechApi.peek).not.toHaveBeenCalled();
  await view.unmount();
});

it("corrects the running clock on reconnect without repeating progress", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  const events = vi.fn();
  const raw = api.watchJob("run", events);
  streams[0].send({ type: "progress", stage: "voice", msg: "half", pct: 50 });
  useStore.getState().pushActivity("intervening");
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } })); });
  const restored = useStore.getState().progress;
  expect(events).toHaveBeenCalledOnce();
  await act(async () => { streams[0].send({ type: "done" }); await raw; });
  expect(restored).toMatchObject({ pct: 50, since: 90000, eta: 10 });
  expect(vi.mocked(journalApi.write).mock.calls.filter(([, msg]) => msg === "half")).toHaveLength(1);
  await view.unmount();
});

it.each(["synth", "cast"] as const)("validates a kindless notice during peek: %s", async kind => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let read!: () => void;
  const pending = new Promise<void>(resolve => { read = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await pending; throw new Error("current peek"); });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  vi.mocked(api.jobs).mockClear().mockResolvedValue({ jobs: [{ ...running, kind }], project_job: null });
  await act(async () => {
    window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", pid: "p", job_id: "run" } }));
  });
  expect(api.jobs).toHaveBeenCalledOnce();
  await act(async () => { read(); });
  if (kind === "synth") {
    expect(model.job?.id).toBe("run");
    expect(model.jobError).toBeNull();
  } else expect(model.jobError).toContain("current peek");
  await view.unmount();
});

it.each(["accepted", "rejected", "stop"])("recovers the active observer during a stalled POST: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const stalled = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" }).mockImplementationOnce(async () => {
    await stalled;
    if (mode === "rejected") throw new Error("late rejection");
    return { job_id: "run", queued: 1 };
  });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  const original = model.job;
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  vi.mocked(api.jobs).mockClear().mockResolvedValue({ jobs: [running], project_job: null });
  if (mode === "stop") vi.mocked(api.jobs).mockRejectedValueOnce(new Error("still offline"));
  for (let i = 0; i < 3; i++) vi.mocked(fetch).mockRejectedValueOnce(new Error("offline"));
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  if (mode === "stop") {
    expect(streams).toHaveLength(1);
    await act(async () => { await model.stopSynth(); });
  }
  const recovered = streams.length;
  const owner = model.job;
  const read = vi.mocked(api.jobs).mock.calls.length;
  await act(async () => { release(); });
  expect(recovered).toBe(2);
  expect(read).toBeGreaterThan(0);
  expect(owner).toBe(original);
  expect(model.job).toBe(original);
  expect(streams).toHaveLength(2);
  if (mode === "rejected") expect(model.jobError).toContain("late rejection");
  if (mode === "stop") expect(api.cancelJob).toHaveBeenCalledWith("run");
  await view.unmount();
  expect(streams[1].close).toHaveBeenCalledOnce();
});

it.each(["notice", "reconnect", "unchanged"])("validates a healthy observer during stalled submission: %s", async mode => {
  const first = mode === "unchanged" ? running : queued;
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [first], project_job: null });
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockReturnValue(new Promise(() => undefined));
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  vi.mocked(api.jobs).mockClear().mockResolvedValue({ jobs: [queued, running], project_job: null });
  if (mode === "reconnect") await act(async () => { await vi.advanceTimersByTimeAsync(5001); });
  await act(async () => {
    if (mode === "reconnect") window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } }));
    else notice(mode === "unchanged" ? "wait" : "run");
  });
  if (mode !== "reconnect") await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const owner = model.job;
  await act(async () => { await model.stopSynth(); });
  await view.unmount();
  expect(api.jobs).toHaveBeenCalled();
  expect(owner?.id).toBe("run");
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  expect(streams).toHaveLength(mode === "unchanged" ? 1 : 2);
});

it.each(["error", "done", "cancelled", "cached", "stop", "late discovery"] as const)("reports an invalidated POST outcome once: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementationOnce(async () => {
    await delayed;
    return { job_id: "old" };
  }).mockResolvedValue({ job_id: "run" });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  const status = mode === "cached" || mode === "stop" || mode === "late discovery" ? "error" : mode;
  const previous: JobSnapshot = { ...running, id: "old", status, error: "old failure" };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: mode === "stop" ? [running, previous] : mode === "late discovery" ? [] : [previous], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  if (mode === "stop") await act(async () => { await model.stopSynth(); });
  else await act(async () => { void model.runSynth({ ids: ["a"] }); });
  if (mode === "cached") useStore.getState().recordTerminal("old", "error");
  if (mode === "late discovery") vi.mocked(api.jobs).mockResolvedValue({ jobs: [running, previous], project_job: null });
  const owner = model.job;
  await act(async () => { release(); });
  expect(model.job).toBe(owner);
  expect(model.job?.id).toBe("run");
  expect(model.jobError).toBeNull();
  await view.unmount();
  expect(useStore.getState().terminalJobs.get("old")?.status).toBe(status);
  expect(vi.mocked(journalApi.write).mock.calls.filter(([tone]) => tone === "error" || tone === "done")).toHaveLength(mode === "cached" ? 0 : 1);
  expect(playSfx).toHaveBeenCalledTimes(mode === "cached" || mode === "cancelled" ? 0 : 1);
});

it.each(["stream", "snapshot", "successor"])("resumes delayed local autoplay after %s", async mode => {
  const play = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("Audio", class extends EventTarget {
    play = play;
    pause = vi.fn();
    load = vi.fn();
    removeAttribute = vi.fn();
    currentTime = 0;
    readyState = 1;
    duration = 2;
  });
  const view = await mount(editor("p"));
  const fresh = structuredClone(book);
  fresh.chapters[0].blocks[0].takes.forEach(take => { take.file = "new.wav"; });
  vi.spyOn(speechApi, "peek").mockResolvedValue(fresh);
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await delayed; return { job_id: "run" }; });
  await act(async () => { void model.runSynth({ force: true }); });
  const done: JobSnapshot = { ...running, status: "done" };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [mode === "snapshot" ? done : running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [done], project_job: null });
  if (mode !== "snapshot") await act(async () => { streams[0].send({ type: "done" }); });
  if (mode === "successor") vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, id: "next" }, done], project_job: null });
  await act(async () => { release(); });
  await view.unmount();
  expect(play).toHaveBeenCalledTimes(mode === "successor" ? 0 : 1);
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
  expect(vi.mocked(journalApi.write).mock.calls.filter(([tone]) => tone === "done")).toHaveLength(1);
});

it.each(["stream", "snapshot"])("stops submission polling after recovered completion via %s", async mode => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockReturnValue(new Promise(() => undefined));
  await act(async () => { void model.runSynth({ force: true }); });
  const done: JobSnapshot = { ...running, status: "done" };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [mode === "stream" ? running : done], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [done], project_job: null });
  if (mode === "stream") await act(async () => { streams[0].send({ type: "done" }); });
  vi.mocked(api.jobs).mockClear();
  await act(async () => { await vi.advanceTimersByTimeAsync(20000); });
  const reads = vi.mocked(api.jobs).mock.calls.length;
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [queued], project_job: null });
  await act(async () => { notice("wait"); });
  expect(model.job?.id).toBe("wait");
  await view.unmount();
  expect(reads).toBe(0);
});

it.each(["known", "older"])("keeps discovering past %s terminal history", async mode => {
  const old: JobSnapshot = { ...running, id: "old", status: "done", created_at: mode === "older" ? 80000 : undefined };
  if (mode === "known") vi.mocked(api.jobs).mockResolvedValue({ jobs: [old], project_job: null });
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockReturnValue(new Promise(() => undefined));
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(api.jobs).mockResolvedValueOnce({ jobs: [old], project_job: null })
    .mockResolvedValue({ jobs: [running, old], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const owner = model.job;
  await act(async () => { await model.stopSynth(); });
  await view.unmount();
  expect(owner?.id).toBe("run");
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  expect(playSfx).not.toHaveBeenCalled();
});

it.each(["empty", "terminal"])("settles queue discovery: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" })
    .mockImplementationOnce(async () => { await pending; return { job_id: "run", queued: 1 }; });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const done: JobSnapshot = { ...running, status: "done" };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: mode === "empty" ? [] : [done], project_job: null });
  await act(async () => { streams[0].send({ type: "done" }); });
  vi.mocked(api.jobs).mockClear();
  await act(async () => { await vi.advanceTimersByTimeAsync(20000); });
  const reads = vi.mocked(api.jobs).mock.calls.length;
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [queued], project_job: null });
  await act(async () => { notice("wait"); });
  await act(async () => { release(); });
  await act(async () => { await model.stopSynth(); });
  await view.unmount();
  expect(reads).toBe(0);
  expect(api.cancelJob).toHaveBeenCalledWith("wait");
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
  expect(vi.mocked(journalApi.write).mock.calls.filter(([tone]) => tone === "done")).toHaveLength(1);
  expect(vi.getTimerCount()).toBe(0);
});

it.each(["running", "empty"])("bounds discovery after undated history: %s", async mode => {
  vi.mocked(api.jobs).mockRejectedValue(new Error("offline"));
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await pending; return { job_id: "run" }; });
  await act(async () => { void model.runSynth({ ids: ["b"], force: true }); });
  const old: JobSnapshot = { ...running, id: "old", status: "done", started_at: undefined };
  vi.mocked(api.jobs).mockResolvedValueOnce({ jobs: [old], project_job: null })
    .mockResolvedValue({ jobs: mode === "running" ? [running, old] : [], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  if (mode === "empty") {
    expect(vi.mocked(api.jobs).mock.calls.length).toBeGreaterThan(2);
    for (let i = 0; i < 8; i++) await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    vi.mocked(api.jobs).mockClear();
    await act(async () => { await vi.advanceTimersByTimeAsync(10000); });
    expect(api.jobs).not.toHaveBeenCalled();
    vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } }));
    });
  }
  const recovered = model.job;
  const { since, eta } = useStore.getState().progress;
  await act(async () => { release(); });
  const confirmed = model.job;
  const progress = useStore.getState().progress;
  await act(async () => { await model.stopSynth(); });
  await view.unmount();
  expect(recovered?.id).toBe("run");
  expect(confirmed).toMatchObject({ id: "run", ids: ["b"], forced: true });
  expect(progress).toMatchObject({ since, eta, pct: 50 });
  expect(eta).not.toBeNull();
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  expect(streams).toHaveLength(1);
  expect(playSfx).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});

it.each(["running", "empty"])("continues past a foreign completion: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await delayed; return { job_id: "run" }; });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  const other: JobSnapshot = { ...running, id: "foreign", created_at: 101000, status: "done" };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [other], project_job: null });
  await act(async () => { notice("foreign"); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const local = { ...running, created_at: 102000, started_at: 102000 };
  if (mode === "running") vi.mocked(api.jobs).mockResolvedValue({ jobs: [local, other], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  if (mode === "running") {
    const owner = model.job;
    const { since, eta } = useStore.getState().progress;
    await act(async () => { release(); });
    expect(owner?.id).toBe("run");
    expect(model.job?.ids).toEqual(["b"]);
    expect(eta).not.toBeNull();
    expect(useStore.getState().progress).toMatchObject({ since, eta, pct: 50 });
    await act(async () => { await model.stopSynth(); });
    expect(api.cancelJob).toHaveBeenCalledWith("run");
    expect(streams).toHaveLength(1);
  } else {
    for (let i = 0; i < 4; i++) await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    expect(vi.mocked(api.jobs).mock.calls.length).toBeGreaterThan(3);
    vi.mocked(api.jobs).mockClear();
    await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
    expect(api.jobs).not.toHaveBeenCalled();
  }
  await view.unmount();
  expect(vi.getTimerCount()).toBe(0);
});

it.each(["predecessor", "expired", "recovered"])("bounds discovery after adoption: %s", async mode => {
  vi.mocked(api.jobs).mockRejectedValue(new Error("offline"));
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await pending; return { job_id: "run" }; });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  const local = { ...running, created_at: 101000, started_at: 102000 };
  const first = mode === "recovered" ? local : { ...running, id: "older", created_at: 89000 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [first], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(model.job?.id).toBe(first.id);
  const done: JobSnapshot = { ...first, status: "done" };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [done], project_job: null });
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
  vi.mocked(api.jobs).mockClear().mockResolvedValue({
    jobs: mode === "predecessor" ? [local, done] : [], project_job: null,
  });
  if (mode === "predecessor") {
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    const owner = model.job;
    const { since, eta } = useStore.getState().progress;
    await act(async () => { release(); });
    const confirmedProgress = useStore.getState().progress;
    await act(async () => { await model.stopSynth(); });
    await view.unmount();
    expect(owner?.id).toBe("run");
    expect(eta).not.toBeNull();
    expect(confirmedProgress).toMatchObject({ since, eta, pct: 50 });
    expect(api.cancelJob).toHaveBeenCalledWith("run");
    expect(streams).toHaveLength(2);
  } else {
    for (let i = 0; i < 5; i++) await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    const reads = vi.mocked(api.jobs).mock.calls.length;
    vi.mocked(api.jobs).mockClear();
    await act(async () => { await vi.advanceTimersByTimeAsync(20000); });
    await view.unmount();
    expect(reads).toBe(mode === "expired" ? 5 : 0);
    expect(api.jobs).not.toHaveBeenCalled();
    expect(streams).toHaveLength(1);
  }
  expect(vi.getTimerCount()).toBe(0);
});

it("ignores old started_at after failed history", async () => {
  vi.mocked(api.jobs).mockRejectedValue(new Error("offline"));
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockReturnValue(new Promise(() => undefined));
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(api.jobs).mockResolvedValueOnce({ jobs: [{ ...running, id: "old", status: "done" }], project_job: null })
    .mockResolvedValue({ jobs: [{ ...running, started_at: 105000 }], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const owner = model.job;
  await view.unmount();
  expect(owner?.id).toBe("run");
  expect(streams).toHaveLength(1);
});

it.each(["before running", "after running", "before missing", "after missing", "before done", "after done",
  "retry done", "successor", "stop", "switch", "manual"])("verification race: %s", async mode => {
  const play = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("Audio", class extends EventTarget {
    play = play;
    pause = vi.fn();
    load = vi.fn();
    removeAttribute = vi.fn();
    currentTime = 0;
    readyState = 1;
    duration = 2;
  });
  const view = await mount(editor("p"));
  const fresh = structuredClone(book);
  fresh.chapters[0].blocks[0].takes.forEach(take => { take.file = "new.wav"; });
  vi.spyOn(speechApi, "peek").mockResolvedValue(fresh);
  let release!: () => void;
  const delayed = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await delayed; return { job_id: "post" }; });
  await act(async () => { void model.runSynth({ ids: ["a"], force: true }); });
  const prior = { ...running, created_at: 100001 };
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [prior], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  let verify!: () => void;
  const check = new Promise<void>(resolve => { verify = resolve; });
  const active = mode.endsWith("running");
  const missing = mode.endsWith("missing");
  const jobs: JobSnapshot[] = [{ ...prior, status: mode === "after running" ? "running" : "done" }];
  if (!missing) jobs.unshift({ ...running, id: "post", created_at: 102000, status: active ? "running" : "done" });
  if (mode === "successor") jobs.unshift({ ...running, id: "next", created_at: 104000 });
  vi.mocked(api.jobs).mockImplementationOnce(async () => {
    await check;
    if (mode === "retry done") throw new Error("offline");
    return { jobs, project_job: null };
  }).mockResolvedValue({ jobs, project_job: null });
  await act(async () => { release(); });
  if (mode.startsWith("before")) await act(async () => { streams[0].send({ type: "done" }); });
  if (mode === "stop") await act(async () => { await model.stopSynth(); });
  if (mode === "switch") await view.rerender(editor("other"));
  if (mode === "manual") await act(async () => { model.listenFrom("a"); });
  play.mockClear();
  await act(async () => { verify(); });
  if (mode === "after running") await act(async () => { streams[0].send({ type: "done" }); });
  const owner = model.job;
  if (active) await act(async () => { streams[1].send({ type: "done" }); });
  await view.unmount();
  if (active) {
    expect(owner).toMatchObject({ id: "post", forced: true, ids: ["a"] });
    expect(streams).toHaveLength(2);
  }
  if (missing) expect(owner).toBeNull();
  if (mode.endsWith("done") || active) {
    expect(useStore.getState().terminalJobs.get("post")?.status).toBe("done");
    expect(playSfx).toHaveBeenCalledTimes(2);
    expect(play).toHaveBeenCalledTimes(1);
  } else expect(play).not.toHaveBeenCalled();
});

it.each(["ids", "suffix"])("retains local %s after a running verification retry", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await pending; return { job_id: "post" }; });
  const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth(mode === "ids" ? { ids: ["b"], force: true } : { from: "b", force: true }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  vi.mocked(api.jobs).mockRejectedValueOnce(new Error("offline"))
    .mockResolvedValue({ jobs: [{ ...running, id: "post" }], project_job: null });
  await act(async () => { release(); });
  const owner = model.job;
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [], project_job: null });
  await act(async () => { streams[1].send({ type: "done" }); });
  await view.unmount();
  expect(owner).toMatchObject({ id: "post", forced: true });
  if (mode === "ids") expect(owner?.ids).toEqual(["b"]);
  else expect(owner?.suffix).toContain("b");
  expect(peek).toHaveBeenCalledTimes(mode === "ids" ? 1 : 0);
  expect(streams).toHaveLength(2);
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
});

it("does not treat a consent-time predecessor as an autoplay successor", async () => {
  const cloud = structuredClone(book);
  cloud.settings.engine = "google";
  cloud.settings.autoplay = true;
  vi.mocked(fetch).mockImplementation(async () => Response.json(cloud, { headers: { "x-project-rev": "1" } }));
  const view = await mount(editor("p"));
  let allow!: (value: boolean) => void;
  vi.spyOn(consent, "askCloud").mockReturnValue(new Promise(resolve => { allow = resolve; }));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await pending; return { job_id: "post" }; });
  const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(cloud);
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [], project_job: null });
  await act(async () => { streams[0].send({ type: "done" }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, id: "post", status: "done", created_at: Date.now() }], project_job: null });
  await act(async () => { allow(true); });
  await act(async () => { release(); });
  await view.unmount();
  expect(peek).toHaveBeenCalledOnce();
  expect(streams).toHaveLength(1);
});

it.each(["direct", "retry", "cancelled", "retry cancelled"])("reports verified local outcome: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await pending; return { job_id: "post" }; });
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  if (mode.startsWith("retry")) vi.mocked(api.jobs).mockRejectedValueOnce(new Error("offline"));
  const cancelled = mode.endsWith("cancelled");
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running,
    { ...running, id: "post", status: cancelled ? "cancelled" : "error", error: "failed" }], project_job: null });
  await act(async () => { release(); });
  expect(model.job?.id).toBe("run");
  const error = model.jobError;
  await view.unmount();
  if (cancelled) {
    expect(error).toBeNull();
    expect(playSfx).not.toHaveBeenCalled();
    expect(useStore.getState().terminalJobs.get("post")?.status).toBe("cancelled");
    return;
  }
  expect(error).toContain("failed");
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("error");
  expect(vi.mocked(journalApi.write).mock.calls.filter(([tone]) => tone === "error")).toHaveLength(1);
});

it.each(["error", "done", "cancelled"] as const)("reports a discovered terminal after POST identifies it: %s", async status => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await pending; return { job_id: "run" }; });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, status, error: "failed synthesis" }], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(playSfx).not.toHaveBeenCalled();
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [], project_job: null });
  await act(async () => { release(); });
  const error = model.jobError;
  await view.unmount();
  expect(useStore.getState().terminalJobs.get("run")?.status).toBe(status);
  if (status === "error") expect(error).toContain("failed synthesis");
  expect(journalApi.write).toHaveBeenCalledOnce();
  expect(playSfx).toHaveBeenCalledTimes(status === "cancelled" ? 0 : 1);
  expect(streams).toHaveLength(0);
});

it("mounts without querying writer activity before a synthesis waits", async () => {
  const useProject = speechProject.useSpeechProject;
  const isBusy = vi.fn(() => false);
  vi.spyOn(speechProject, "useSpeechProject").mockImplementation(function useTestProject(pid) {
    const state = useProject(pid);
    return { ...state, diagnosticActivity: { ...state.diagnosticActivity, isBusy } };
  });
  const view = await mount(editor("p"));
  expect(isBusy).not.toHaveBeenCalled();
  await view.unmount();
});

it("dispatches only after a busy writer commits the refreshed document", async () => {
  const view = await mount(editor("p"));
  let release!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
  const synth = vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", job: true, job_id: "run" } }));
  });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  expect(synth).not.toHaveBeenCalled();
  await act(async () => { release(Response.json(book, { headers: { "x-project-rev": "2" } })); });
  expect(synth).toHaveBeenCalledOnce();
  await view.unmount();
});

it("restores controls while preflight awaits a document refresh", async () => {
  const view = await mount(editor("p"));
  let release!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
  const synth = vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "unexpected" });
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", job: true, job_id: "run" } }));
  });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(model.job?.id).toBe("run");
  await act(async () => { await model.stopSynth(); });
  await act(async () => { release(Response.json(book, { headers: { "x-project-rev": "2" } })); });
  expect(synth).not.toHaveBeenCalled();
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  await view.unmount();
});

it.each(["stop", "retry"])("discovers during stalled cloud consent: %s", async mode => {
  const cloud = structuredClone(book);
  cloud.settings.engine = "google";
  vi.mocked(fetch).mockImplementation(async () => Response.json(cloud, { headers: { "x-project-rev": "1" } }));
  const view = await mount(editor("p"));
  let release!: (answer: boolean) => void;
  const pending = new Promise<boolean>(resolve => { release = resolve; });
  vi.spyOn(consent, "askCloud").mockReturnValueOnce(pending).mockResolvedValue(true);
  const synth = vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run", queued: 1 });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { notice("run"); await vi.advanceTimersByTimeAsync(5000); });
  const owner = model.job;
  if (mode === "stop") await act(async () => { await model.stopSynth(); });
  else await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { release(true); });
  await view.unmount();
  expect(owner?.id).toBe("run");
  expect(synth.mock.calls.map(([, scope]) => scope.ids)).toEqual(mode === "stop" ? [] : [["a"]]);
  if (mode === "stop") expect(api.cancelJob).toHaveBeenCalledWith("run");
});

it.each(["match", "different", "reject", "stop", "switch", "unmount"])("discovers during a stalled first POST: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => {
    await pending;
    if (mode === "reject") throw new Error("late rejection");
    return { job_id: mode === "different" ? "next" : "run" };
  });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  vi.mocked(api.jobs).mockClear().mockResolvedValue({ jobs: [queued, running], project_job: null });
  await act(async () => { notice("run"); });
  expect(api.jobs).not.toHaveBeenCalled();
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const adopted = model.job;
  if (mode === "stop" && adopted) await act(async () => { await model.stopSynth(); });
  if (mode === "different") vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, id: "next" }, queued], project_job: null });
  if (mode === "switch") await view.rerender(editor("other"));
  if (mode === "unmount") await view.unmount();
  await act(async () => { release(); });
  const owner = model.job;
  if (mode === "match") {
    vi.mocked(api.jobs).mockResolvedValue({ jobs: [], project_job: null });
    const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(book);
    await act(async () => { streams[0].send({ type: "done" }); });
    expect(peek).toHaveBeenCalledOnce();
    expect(model.job).toBeNull();
  }
  if (mode !== "unmount") await view.unmount();
  expect(adopted?.id).toBe("run");
  expect(adopted?.ids).toBeNull();
  expect(speechApi.synth).toHaveBeenCalledOnce();
  if (mode === "match") expect(owner?.ids).toEqual(["b"]);
  if (mode === "different") expect(owner).toMatchObject({ id: "next", ids: ["b"] });
  if (mode === "reject" || mode === "stop") expect(owner).toBe(adopted);
  if (mode === "stop") expect(api.cancelJob).toHaveBeenCalledWith("run");
  if (mode === "switch") expect(owner).toBeNull();
  expect(streams).toHaveLength(mode === "different" ? 2 : 1);
  expect(streams[0].close).toHaveBeenCalledOnce();
});

it.each(["done", "stop", "successor"])("retires a stalled submission after discovery: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementationOnce(async () => {
    await pending;
    return { job_id: "run" };
  }).mockResolvedValue({ job_id: "next" });
  const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(model.job?.id).toBe("run");
  if (mode === "stop") await act(async () => { await model.stopSynth(); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: mode === "successor" ? [{ ...running, id: "next" }] : [], project_job: null });
  await act(async () => { streams[0].send({ type: mode === "stop" ? "cancelled" : "done" }); });
  if (mode !== "successor") await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const owner = model.job;
  await act(async () => { release(); });
  expect(owner?.id).toBe("next");
  expect(model.job).toBe(owner);
  expect(streams).toHaveLength(2);
  await act(async () => { streams[1].send({ type: "progress", pct: 78 }); });
  expect(useStore.getState().progress.pct).toBe(78);
  expect(peek).not.toHaveBeenCalled();
  await view.unmount();
});

it.each([4999, 5000, 5001])("bounds the POST gate independently of retirement at %i ms", async delay => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" })
    .mockReturnValueOnce(new Promise(() => undefined)).mockResolvedValue({ job_id: "next" });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(delay); });
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { void model.runSynth({ ids: ["old"] }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(2); });
  const owner = model.job;
  await view.unmount();
  expect(owner).toMatchObject({ id: "next", ids: ["old"] });
});

it.each([4999, 5000, 5001])("keeps the first scope across a waiting append at %i ms", async delay => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  const synth = vi.spyOn(speechApi, "synth").mockImplementationOnce(async () => { await pending; return { job_id: "run" }; })
    .mockResolvedValue({ job_id: "run", queued: 1 });
  await act(async () => { void model.runSynth(delay === 4999 ? { ids: ["b"], force: true } : { from: "b", force: true }); });
  let reveal!: () => void;
  const discovery = new Promise<void>(resolve => { reveal = resolve; });
  vi.mocked(api.jobs).mockImplementation(async () => {
    await discovery;
    return { jobs: [running], project_job: null };
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(delay); });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  if (delay < 5000) {
    expect(synth).toHaveBeenCalledOnce();
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
  }
  expect(synth).toHaveBeenCalledTimes(2);
  if (delay === 5000) await act(async () => { release(); });
  await act(async () => { reveal(); });
  const { since, eta } = useStore.getState().progress;
  expect(model.job?.id).toBe("run");
  await act(async () => { release(); });
  expect(model.job?.forced).toBe(true);
  expect(model.job?.candidates?.has("b")).toBe(true);
  if (delay === 4999) expect(model.job?.ids).toEqual(["b"]);
  else expect(model.job?.suffix).toContain("b");
  expect(useStore.getState().progress).toMatchObject({ since, eta });
  expect(streams).toHaveLength(1);
  await act(async () => { await model.stopSynth(); });
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  await act(async () => { streams[0].send({ type: "cancelled" }); });
  expect(model.job).toBeNull();
  await view.unmount();
});

it.each(["ids", "suffix"])("restores delayed scope after append: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementationOnce(async () => { await pending; return { job_id: "run" }; })
    .mockResolvedValue({ job_id: "run", queued: 1 });
  await act(async () => { void model.runSynth(mode === "ids" ? { ids: ["b"], force: true } : { from: "b", force: true }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const { since, eta } = useStore.getState().progress;
  await act(async () => { await model.runSynth({ ids: ["a"] }); });
  await act(async () => { release(); });
  const owner = model.job;
  expect(useStore.getState().progress).toMatchObject({ since, eta });
  await act(async () => { await model.stopSynth(); });
  await act(async () => { streams[0].send({ type: "cancelled" }); });
  expect(model.job).toBeNull();
  await view.unmount();
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  expect(streams).toHaveLength(1);
  expect(owner?.forced).toBe(true);
  expect(owner?.candidates?.has("b")).toBe(true);
  if (mode === "ids") expect(owner?.ids).toEqual(["b"]);
  else expect(owner?.suffix).toContain("b");
});

it.each(["done", "error", "cancelled"] as const)("reports unseen queue owner: %s", async status => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run", queued: 1 });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, status, error: "queue failure" }], project_job: null });
  await act(async () => { await model.runSynth({ ids: ["a"] }); });
  await act(async () => { notice("run"); });
  await view.unmount();
  expect(useStore.getState().terminalJobs.get("run")?.status).toBe(status);
  expect(playSfx).toHaveBeenCalledTimes(status === "cancelled" ? 0 : 1);
  expect(streams).toHaveLength(0);
});

it.each([1000, 6000])("discovers a replacement after owner retirement at %i", async delay => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" }).mockReturnValue(new Promise(() => undefined));
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(delay); });
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, id: "next", created_at: Date.now() }], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(30000); });
  const owner = model.job;
  await act(async () => { await model.stopSynth(); });
  await view.unmount();
  expect(owner?.id).toBe("next");
  expect(api.cancelJob).toHaveBeenCalledWith("next");
});

it("keeps delayed submission scope after an unrelated observer retires", async () => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" })
    .mockImplementationOnce(async () => { await pending; return { job_id: "next" }; });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5001); });
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { release(); });
  const owner = model.job;
  await view.unmount();
  expect(owner).toMatchObject({ id: "next", ids: ["b"] });
});

it.each(["cached", "discovered", "late terminal", "missing", "newer"])("checks conflicting POST ownership: %s", async mode => {
  const view = await mount(editor("p"));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await pending; return { job_id: "post" }; });
  const peek = vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  const done = { ...running, id: "post", status: "done" as const };
  if (mode === "cached") useStore.getState().recordTerminal("post", "done");
  vi.mocked(api.jobs).mockResolvedValue({ jobs: mode === "discovered" ? [running, done] : [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  const owner = model.job;
  const since = useStore.getState().progress.since;
  const jobs: JobSnapshot[] = mode === "newer" ? [{ ...running, id: "post" }, { ...running, status: "done" }]
    : mode === "late terminal" ? [running, done] : [queued, running];
  vi.mocked(api.jobs).mockResolvedValue({ jobs, project_job: null });
  await act(async () => { release(); });
  if (mode === "newer") {
    expect(model.job).toMatchObject({ id: "post", ids: ["b"] });
    expect(useStore.getState().progress).toMatchObject({ pct: 50, job: { id: "post" } });
  } else {
    expect(model.job).toBe(owner);
    expect(streams).toHaveLength(1);
    await act(async () => { streams[0].send({ type: "progress", stage: "voice", pct: 70 }); });
    expect(useStore.getState().progress).toMatchObject({ pct: 70, since });
    expect(peek).not.toHaveBeenCalled();
  }
  await act(async () => { await model.stopSynth(); });
  expect(api.cancelJob).toHaveBeenCalledWith(mode === "newer" ? "post" : "run");
  await view.unmount();
});

it("unblocks a fresh scope when a local owner finishes during a stalled queue POST", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "run" })
    .mockReturnValueOnce(new Promise(() => undefined)).mockResolvedValue({ job_id: "next" });
  await act(async () => { void model.runSynth({ ids: ["a"] }); });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { void model.runSynth({ ids: ["old"] }); });
  expect(model.job).toMatchObject({ id: "next", ids: ["old"] });
  await view.unmount();
});

it("discovers a stalled POST behind a retired autoplay observer", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "peek").mockReturnValue(new Promise(() => undefined));
  vi.spyOn(speechApi, "synth").mockResolvedValueOnce({ job_id: "old" }).mockReturnValue(new Promise(() => undefined));
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { notice("run"); await vi.advanceTimersByTimeAsync(5000); });
  expect(model.job?.id).toBe("run");
  await act(async () => { await model.stopSynth(); });
  expect(api.cancelJob).toHaveBeenCalledWith("run");
  await view.unmount();
});

it("defers reconnect discovery across a submission", async () => {
  const view = await mount(editor("p"));
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.spyOn(speechApi, "synth").mockImplementation(async () => { await pending; return { job_id: "run" }; });
  await act(async () => { void model.runSynth({ ids: ["b"] }); });
  vi.mocked(api.jobs).mockClear().mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } })); });
  expect(api.jobs).not.toHaveBeenCalled();
  await act(async () => { finish(); });
  expect(api.jobs).toHaveBeenCalledOnce();
  expect(model.job?.ids).toEqual(["b"]);
  expect(streams).toHaveLength(1);
  expect(useStore.getState().progress.pct).toBe(50);
  await view.unmount();
});

it("keeps autoplay after a historical terminal replay", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let read!: () => void;
  const peek = new Promise<void>(resolve => { read = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await peek; throw new Error("current peek"); });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementationOnce(async () => {
    await pending;
    return { jobs: [{ ...running, created_at: 80000, status: "done" },
      { ...running, id: "local", created_at: 99000, started_at: 99000, status: "done" }], project_job: null };
  });
  await act(async () => { notice("run"); });
  await act(async () => { streams[1].send({ type: "done" }); read(); });
  await act(async () => { finish(); });
  expect(model.jobError).toContain("current peek");
  await view.unmount();
});

it("rejects a superseded peek even when the replacement has already finished", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let read!: () => void;
  const peek = new Promise<void>(resolve => { read = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await peek; throw new Error("obsolete peek"); });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementationOnce(async () => {
    await pending;
    return { jobs: [{ ...running, status: "done" }], project_job: null };
  });
  await act(async () => { notice("run"); });
  await act(async () => { streams[1].send({ type: "done" }); });
  expect(model.job).toBeNull();
  await act(async () => { finish(); read(); });
  expect(model.jobError).toBeNull();
  expect(model.job).toBeNull();
  await view.unmount();
});

it("releases completed synthesis when notice validation fails", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  vi.spyOn(speechApi, "peek").mockResolvedValue(book);
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(api.jobs).mockRejectedValue(new Error("unavailable"));
  await act(async () => { notice("run"); streams[0].send({ type: "done" }); });
  expect(model.jobError).toBeTruthy();
  expect(model.job).toBeNull();
  expect(speechApi.peek).not.toHaveBeenCalled();
  await view.unmount();
});

it.each([true, false, "completed"] as const)("revalidates a reconnect during peek before releasing autoplay: replacement=%s", async replacement => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let release!: () => void;
  const peek = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await peek; throw new Error("controlled peek"); });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  let finish!: () => void;
  const stale = new Promise<void>(resolve => { finish = resolve; });
  let validate!: () => void;
  const fresh = new Promise<void>(resolve => { validate = resolve; });
  vi.mocked(api.jobs).mockClear().mockImplementationOnce(async () => {
    await stale;
    return { jobs: replacement === "completed" ? [{ ...running, id: "other", status: "done" as const, created_at: 101000 }] : [], project_job: null };
  }).mockImplementationOnce(async () => {
    await fresh;
    return { jobs: replacement ? [running] : [], project_job: null };
  });
  await act(async () => { notice("other"); });
  for (let i = 0; i < 3; i++) await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "everything" } }));
  });
  expect(api.jobs).toHaveBeenCalledOnce();
  if (replacement !== "completed") await act(async () => { release(); });
  await act(async () => { finish(); });
  expect(api.jobs).toHaveBeenCalledTimes(2);
  expect(model.jobError).toBeNull();
  await act(async () => { validate(); });
  if (replacement) {
    expect(model.job?.id).toBe("run");
    if (replacement === "completed") await act(async () => { release(); });
    expect(model.jobError).toBeNull();
  } else expect(model.jobError).toContain("controlled peek");
  await view.unmount();
});

it.each(["before terminal", "during peek"])("waits for stale notice validation %s", async when => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let read!: () => void;
  const peek = new Promise<void>(resolve => { read = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await peek; throw new Error("controlled peek"); });
  await act(async () => { void model.runSynth({ force: true }); });
  if (when === "during peek") await act(async () => { streams[0].send({ type: "done" }); });
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementation(async () => {
    await pending;
    return { jobs: [{ ...running, status: "done" }], project_job: null };
  });
  await act(async () => { notice("run"); });
  if (when === "before terminal") await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { read(); });
  expect(model.jobError).toBeNull();
  await act(async () => { finish(); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  expect(model.jobError).toContain("controlled peek");
  await view.unmount();
});

it("dismisses the discovery alert without cancelling retry", async () => {
  vi.mocked(api.jobs).mockRejectedValue(new Error("offline"));
  const view = await mount(editor("p"));
  expect(model.jobError).toBeTruthy();
  await act(async () => { model.setJobError(null); });
  expect(model.jobError).toBeNull();
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running], project_job: null });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(model.job?.id).toBe("run");
  await view.unmount();
});

it("keeps queued local autoplay after a stale notice", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "wait" });
  vi.spyOn(speechApi, "peek").mockRejectedValue(new Error("controlled peek"));
  await act(async () => { void model.runSynth({ force: true }); });
  streams[0].send({ type: "queued", position: 1 });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [queued, { ...running, status: "done" }], project_job: null });
  await act(async () => { notice("run"); });
  streams[0].send({ type: "running" });
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  await view.unmount();
});

it.each([false, true])("isolates provisional 404 during validation: adopted=%s", async adopted => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "local" });
  let release!: () => void;
  const peek = new Promise<void>(resolve => { release = resolve; });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => { await peek; return book; });
  await act(async () => { void model.runSynth({ force: true }); });
  await act(async () => { streams[0].send({ type: "done" }); });
  let finish!: () => void;
  const validation = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementationOnce(async () => {
    await validation;
    return { jobs: adopted ? [running] : [], project_job: null };
  });
  await act(async () => { notice("run"); });
  vi.mocked(fetch).mockResolvedValueOnce(new Response(null, { status: 404 }));
  await act(async () => { streams[1].onerror(); });
  const provisional = model.jobError;
  await act(async () => { finish(); });
  expect(model.jobError).toBeNull();
  expect(provisional).toBeNull();
  expect(model.job?.id).toBe(adopted ? "run" : undefined);
  await act(async () => { release(); });
  await view.unmount();
});

it("allows autoplay after a stale replacement notice", async () => {
  const view = await mount(editor("p"));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "run" });
  vi.spyOn(speechApi, "peek").mockRejectedValue(new Error("controlled peek"));
  await act(async () => { void model.runSynth({ force: true }); });
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [running, { ...queued, status: "done" }], project_job: null });
  await act(async () => { notice("wait"); });
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(speechApi.peek).toHaveBeenCalledOnce();
  await view.unmount();
});

it("does not revive a bridge completion", async () => {
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementation(async () => {
    await pending;
    return { jobs: [running], project_job: null };
  });
  const host = await mount(<BridgeHost />);
  const view = await mount(editor("p"));
  await act(async () => { notice("run"); });
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { finish(); });
  expect(streams).toHaveLength(1);
  expect(model.job).toBeNull();
  expect(useStore.getState().activities.filter(a => a.kind === "done")).toHaveLength(1);
  await view.unmount();
  await host.unmount();
});

it("isolates late jobs and notices across projects", async () => {
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.mocked(api.jobs).mockImplementation(async pid => {
    if (pid === "p") await pending;
    return { jobs: [running, { ...queued, pid: "other", status: "done" }], project_job: null };
  });
  const view = await mount(editor("p"));
  await view.rerender(editor("other"));
  await act(async () => { finish(); notice("run"); });
  expect(model.job).toBeNull();
  expect(streams).toHaveLength(0);
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [{ ...running, pid: "other" }], project_job: null });
  await act(async () => { notice("run", "other"); notice("run", "other"); });
  expect(model.job?.id).toBe("run");
  expect(streams).toHaveLength(1);
  const late = streams[0].onmessage;
  vi.mocked(api.jobs).mockResolvedValue({ jobs: [], project_job: null });
  await view.rerender(editor("p"));
  await act(async () => { late({ data: '{"type":"done"}' }); });
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(useStore.getState().activities.some(a => a.kind === "done")).toBe(false);
  expect(model.job).toBeNull();
  await view.unmount();
});
